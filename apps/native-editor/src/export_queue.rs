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
//! in their original order. [`ExportQueue::retry_job`] /
//! [`ExportQueue::retry_all_failed`] are the one transition out of a
//! terminal state: a `Failed` job (only `Failed`, and only under the
//! [`MAX_JOB_ATTEMPTS`] retry cap) goes back to `Queued` in place;
//! `Done` / `Cancelled` jobs are never retried (see `retry_job`).
//!
//! Runners claim the first queued job (state -> `Running`), execute it on
//! one background thread, and write the result back
//! (`Running` -> `Done` / `Failed`, or `Cancelled`; see below). Claims are
//! single-flight at queue level (T973): while any job is `Running`, every
//! `run_next_in_background*` entry point refuses to claim and returns
//! `None` without changing any state, so N calls can never spawn N
//! concurrent ffmpeg encodes. The check lives inside the shared claim
//! helper under the caller's queue lock (see
//! [`has_running_job`] / [`running_job_id`]), so check-and-flip is atomic
//! against concurrent claims. Two forms:
//!
//! Output-path collisions are guarded twice (T919: two concurrent
//! ffmpeg `-y` encodes to the same `settings.output_path` would
//! corrupt each other's file). [`enqueue_checked`] rejects a new
//! job whose output path exactly matches (lossy string equality, no
//! path normalization) a `Queued` or `Running` job -- terminal jobs
//! never block, so a finished render's path can be reused. The
//! unchecked [`ExportQueue::enqueue`] stays for existing callers
//! (the export dialog, T846), but new integrators should switch to
//! the checked form. As a second defense, the claim picker
//! (`claim_next_queued`, called under the single-flight claim the
//! public runners use) skips queued jobs whose output collides
//! with a `Running` job and tries the next queued job, leaving the
//! skipped job `Queued`; see its doc for the ordering-fairness
//! trade-off.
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
//! - [`run_next_in_background_native`] + [`NativeExportPlan`]: the
//!   native-direct (cuts-only timeline) runner
//!   (EXPORT-RUNNER-INTEGRATION-SPEC Phase 1, §3): steps the observed
//!   `crate::export` stage runners (mixdown, optional loudness, video
//!   -- with optional caption burn-in inside it when the plan carries
//!   a [`BurnInPlan`] (T2534), and with a [`LutPlan`] carrier
//!   probe-gated for `lut3d` at the same stage (T2548; the
//!   lut+burn-in segment runners in `crate::export` landed in
//!   T2551 for both the concat and the xfade graphs -- lut3d
//!   spliced before `subtitles` -- and the queue selects them
//!   here, T2561, so xfade+burn-in and xfade+LUT compose instead
//!   of hard-failing), and with per-sector HSL on any plan spec
//!   detected via `crate::export::clip_uses_hsl_sectors` (T2748:
//!   generated `.cube` files written beside the mask writes,
//!   `lut3d` probe-gated pre-stage, observed sector/`_with_masks`
//!   sector runners selected by the pure
//!   `native_video_runner_kind` matrix; a resolved queue LUT
//!   combined with sectors rejects by name, since the sector
//!   builders carry no queue-level segment) -- mux, finish) for
//!   one extracted plan
//!   under one temp dir, maps
//!   observer-reported stage-local fractions (plus stage-endpoint
//!   floors) onto `Running{progress01}` with the spec weights
//!   ([`stage_progress01`]), shares the runner cancel flag with every
//!   stage observer, and records loudness fallbacks as the job
//!   `warning`.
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
//!
//! Queue persistence (MIGRATION 3.10.5: [`queue_to_json`] /
//! [`queue_from_json`] / [`save_queue_to_path`] / [`load_queue_from_path`])
//! stores queue STATE only -- each job's id, label, settings, state,
//! retry count (`attempts`, T1294), warning (`warning`, T1451),
//! loudness target (T2723), and frozen caption-track pick
//! (`caption_track_id` / `caption_track_recorded`, T3075),
//! plus the `next_id` counter -- never
//! runners, threads, or cancel flags.
//! A job saved mid-encode ([`JobState::Running`]) is restored as
//! [`JobState::Queued`] (see [`queue_from_json`]): an interrupted encode
//! restarts from the first frame and is never resumed mid-encode.
//! Terminal jobs (`Done` / `Failed` / `Cancelled`) restore exactly as
//! saved.
//!
//! The app-facing file layer on top of that DTO (3.10.5 B-wiring) is
//! [`save_queue_snapshot`] / [`load_queue_snapshot`] /
//! [`sanitize_loaded_queue`] / [`default_queue_path`]: an atomic
//! temp-sibling save (the `crate::settings` `save_to_path` pattern),
//! a load where a missing file is a fresh empty queue, and the
//! default location beside `settings.json` in the shared config
//! directory. App startup load / save-on-change wiring is a follow-up
//! in the app layer (see [`default_queue_path`]); the older
//! `save_queue_to_path` / `load_queue_from_path` pair (project_io
//! rolling `.bak`, missing file is an `Err`) is unchanged.

use crate::export::{
    assembled_command, build_ffmpeg_args, check_output_file, expected_rgba_frame_bytes,
    ffmpeg_program, parse_ffmpeg_progress_line, validate_rgba_frame_len, ExportFormat,
    ExportProgress, ExportSettings, StageObserver, VideoInputSpec,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet, VecDeque};
use std::ffi::OsString;
use std::fmt;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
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
/// [`JobState::is_terminal`]): no runner transition leaves them and
/// [`ExportQueue::clear_finished`] removes them. The one exception is
/// an explicit [`ExportQueue::retry_job`], which returns a `Failed`
/// job (under the [`MAX_JOB_ATTEMPTS`] cap) to [`JobState::Queued`];
/// `Done` and `Cancelled` never leave via retry.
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

/// Maximum number of times [`retry_job`] will re-queue one job after a
/// failure (T1294). [`ExportJob::attempts`] counts those successful
/// re-queues; a retry that would exceed this cap returns `false` and
/// leaves the failed job untouched.
pub const MAX_JOB_ATTEMPTS: u32 = 3;

/// One export waiting in (or finished in) an [`ExportQueue`].
///
/// `attempts` was added in T1294: a grep for struct-literal
/// constructions of this type found none outside this module (the
/// export dialog enqueues via [`ExportQueue::enqueue`]), so the new
/// field breaks no in-workspace literal construction. `warning`
/// (T1451) follows the same precedent: like `attempts`, it is set
/// only through this module's own construction sites
/// ([`ExportJob::new`], the snapshot conversions, `retry_job`), so
/// it breaks no in-workspace literal construction either. The
/// T2723 loudness target fields follow the same precedent.
/// The T3075 frozen caption-track pick fields
/// (`caption_track_id` / `caption_track_recorded`) follow it too.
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
    /// How many times [`ExportQueue::retry_job`] has re-queued this job
    /// after a failure (`0` for a never-retried job). Only a successful
    /// retry increments it -- claims/runs do not -- so it counts
    /// retries, not total runs, and is capped at [`MAX_JOB_ATTEMPTS`].
    /// Persisted in [`ExportJobSnapshot`]; snapshots written before
    /// this field existed restore as `0`.
    pub attempts: u32,
    /// Optional non-fatal notice recorded against this job (T1451),
    /// e.g. a fallback the runner applied while still succeeding --
    /// warnings surface on [`JobState::Done`] jobs. `None` (the
    /// [`ExportJob::new`] default) means no notice. Set/cleared via
    /// [`set_warning`] (or read via [`job_warning`]); cleared by a
    /// successful [`retry_job`]. Persisted in [`ExportJobSnapshot`];
    /// snapshots written before this field existed restore as `None`.
    pub warning: Option<String>,
    /// Caller loudness target for this job (T2723), in LUFS:
    /// `Some(target)` is threaded to the measured loudnorm passes
    /// (sanitized by editor-core into `-40..=-5` LUFS at apply time);
    /// `None` (the [`ExportJob::new`] default) means the legacy
    /// `-16` LUFS default. Stored verbatim -- clamping is the
    /// setting site's job (the app passes the inspector's clamped
    /// target) and editor-core's apply-time sanitize is the
    /// backstop. Set via [`ExportQueue::set_loudness_target`] (or
    /// copied from [`NativeExportPlan`] at claim time in
    /// [`run_next_in_background_native`]); preserved by
    /// [`retry_job`]. Persisted in [`ExportJobSnapshot`]; snapshots
    /// written before this field existed restore as `None` (and
    /// `None` is omitted from the JSON entirely).
    pub loudness_target_lufs: Option<f64>,
    /// Caller true-peak ceiling for this job (T2723), in dBTP:
    /// `Some(ceiling)` is threaded alongside
    /// [`Self::loudness_target_lufs`] (sanitized into `-3..=0` dBTP
    /// at apply time); `None` (the default) means the legacy
    /// `-1.5` dBTP default. Same storage/persistence rules as
    /// [`Self::loudness_target_lufs`].
    pub loudness_true_peak: Option<f64>,
    /// Frozen caption-track pick for this job (T3075, T3018
    /// drain-divergence follow-up): the caption track chosen at
    /// export start (the panel's sanitized `track_filter`, see
    /// [`NativeExportPlan::caption_track_id`]), sanitized on the
    /// way in (trim/cap at
    /// `crate::captions::MAX_CAPTION_TRACK_FILTER_LEN` chars,
    /// empty/blank -> `None`, the all-tracks pick). Read together
    /// with [`Self::caption_track_recorded`]: `Some(id)` is a
    /// frozen single-track pick; `None` is a frozen all-tracks
    /// pick when recorded, and the legacy unrecorded pick when
    /// not. Set via [`ExportQueue::set_caption_track_id`] (or
    /// copied from [`NativeExportPlan`] at claim time in
    /// [`run_next_in_background_native`]); preserved by
    /// [`retry_job`]. Persisted in [`ExportJobSnapshot`];
    /// snapshots written before this field existed restore as
    /// `None` (and `None` is omitted from the JSON entirely).
    pub caption_track_id: Option<String>,
    /// Whether [`Self::caption_track_id`] carries a frozen pick
    /// (T3075): `true` once a pick was recorded at enqueue/start
    /// via [`ExportQueue::set_caption_track_id`] (or the claim-time
    /// plan copy) -- including a recorded `None`, the frozen
    /// all-tracks intent; `false` (the [`ExportJob::new`] default)
    /// means no pick was ever recorded (a legacy/pre-T3075 job),
    /// so a queued drain falls back to the captions panel's live
    /// filter exactly as before T3075. There is deliberately no
    /// un-record API: setting a pick always records it (a `None`
    /// value freezes all-tracks). Same storage/persistence rules
    /// as [`Self::caption_track_id`].
    pub caption_track_recorded: bool,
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
            attempts: 0,
            warning: None,
            loudness_target_lufs: None,
            loudness_true_peak: None,
            caption_track_id: None,
            caption_track_recorded: false,
        }
    }
}

/// One job's recorded loudness target (T2723): `(target_lufs,
/// true_peak)`, either leg `None` for the legacy default (see
/// [`ExportJob::loudness_target_lufs`]); the outer `None` of
/// [`job_loudness_target`] itself means an unknown job.
pub type JobLoudnessTarget = (Option<f64>, Option<f64>);

/// One job's frozen caption-track pick (T3075): `Some(Some(id))`
/// is a recorded single-track pick, `Some(None)` is a recorded
/// all-tracks pick (see [`ExportJob::caption_track_recorded`]),
/// and the outer `None` of [`job_caption_track_pick`] itself
/// means the job carries no recorded pick (unknown id, or a
/// legacy job no pick was ever recorded on).
pub type JobCaptionTrackPick = Option<Option<String>>;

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

/// One claimed job handed from the claim picker to its runner:
/// `(job_id, settings)` (see the `claim_next_queued` picker) --
/// the thread must not hold the queue lock while the runner
/// executes, hence the cloned settings.
type ClaimedJob = (ExportJobId, ExportSettings);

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
    ///
    /// This form is unchecked with respect to output paths: it happily
    /// enqueues a second job for a `settings.output_path` that is already
    /// queued or running, and two such jobs reaching ffmpeg concurrently
    /// would corrupt each other's output (T919). It is kept unchanged
    /// for existing callers (the export dialog, T846); new integrators
    /// should prefer [`enqueue_checked`] (or
    /// [`ExportQueue::enqueue_checked`]), which rejects those collisions.
    pub fn enqueue(
        &mut self,
        settings: ExportSettings,
        label: impl Into<String>,
    ) -> ExportJobId {
        let id = self.allocate_id();
        self.jobs.push(ExportJob::new(id, settings, label));
        id
    }

    /// Checked form of [`ExportQueue::enqueue`]: append `job` only when
    /// its `settings.output_path` is not already queued or running (see
    /// the free [`enqueue_checked`] for the exact rules); method form of
    /// that function.
    pub fn enqueue_checked(&mut self, job: ExportJob) -> Result<ExportJobId, String> {
        crate::export_queue::enqueue_checked(self, job)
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

    /// Cancel every [`JobState::Queued`] job and return how many were
    /// cancelled; method form of the free `cancel_all_queued` function
    /// (see there). [`JobState::Running`], `Done`, `Failed` and
    /// already-`Cancelled` jobs are left untouched.
    pub fn cancel_all_queued(&mut self) -> usize {
        crate::export_queue::cancel_all_queued(self)
    }

    /// Re-queue a failed job for another run; method form of the free
    /// `retry_job` function (see there for the full Failed-only rules,
    /// the [`MAX_JOB_ATTEMPTS`] cap, and what is cleared).
    pub fn retry_job(&mut self, id: ExportJobId) -> bool {
        crate::export_queue::retry_job(self, id)
    }

    /// Re-queue every retryable [`JobState::Failed`] job and return how
    /// many were re-queued; method form of the free `retry_all_failed`
    /// function (see there).
    pub fn retry_all_failed(&mut self) -> usize {
        crate::export_queue::retry_all_failed(self)
    }

    /// Record (or clear, with `None`) a job's non-fatal warning;
    /// method form of the free [`set_warning`] function (see there
    /// for the any-existing-job rule).
    pub fn set_warning(&mut self, id: ExportJobId, warning: Option<String>) -> bool {
        crate::export_queue::set_warning(self, id, warning)
    }

    /// A job's recorded warning, if any; method form of the free
    /// [`job_warning`] function (see there).
    pub fn job_warning(&self, id: ExportJobId) -> Option<&str> {
        crate::export_queue::job_warning(self, id)
    }

    /// Record (or clear, with `None`s) a job's loudness target
    /// (T2723); method form of the free [`set_loudness_target`]
    /// function (see there).
    pub fn set_loudness_target(
        &mut self,
        id: ExportJobId,
        loudness_target_lufs: Option<f64>,
        loudness_true_peak: Option<f64>,
    ) -> bool {
        crate::export_queue::set_loudness_target(self, id, loudness_target_lufs, loudness_true_peak)
    }

    /// A job's recorded loudness target, if the job exists (T2723);
    /// method form of the free [`job_loudness_target`] function (see
    /// there).
    pub fn job_loudness_target(
        &self,
        id: ExportJobId,
    ) -> Option<JobLoudnessTarget> {
        crate::export_queue::job_loudness_target(self, id)
    }

    /// Record a job's frozen caption-track pick (T3075),
    /// sanitizing it first; method form of the free
    /// [`set_caption_track_id`] function (see there).
    pub fn set_caption_track_id(
        &mut self,
        id: ExportJobId,
        caption_track_id: Option<String>,
    ) -> bool {
        crate::export_queue::set_caption_track_id(self, id, caption_track_id)
    }

    /// A job's recorded caption-track pick, if any (T3075);
    /// method form of the free [`job_caption_track_pick`] function
    /// (see there).
    pub fn job_caption_track_pick(
        &self,
        id: ExportJobId,
    ) -> JobCaptionTrackPick {
        crate::export_queue::job_caption_track_pick(self, id)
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

    /// The first [`JobState::Running`] job in queue order, if any: the
    /// job currently holding the single flight slot (see the claim
    /// guard on `claim_next_single_flight`). Snapshot only -- concurrent
    /// callers must not treat a `None` here as a reservation; the
    /// authoritative check is the one the claim makes under the lock.
    pub fn running_job_id(&self) -> Option<ExportJobId> {
        self.jobs
            .iter()
            .find(|job| matches!(job.state, JobState::Running { .. }))
            .map(|job| job.id)
    }

    /// Whether any job is [`JobState::Running`] (see
    /// [`ExportQueue::running_job_id`]).
    pub fn has_running_job(&self) -> bool {
        self.running_job_id().is_some()
    }

    /// Whether `output_path` is already the `settings.output_path` of a
    /// queued or running job in this queue (see the free
    /// [`output_path_in_use`] for the exact equality rule); method form
    /// of that function.
    pub fn output_path_in_use(
        &self,
        output_path: &str,
        excluding: Option<ExportJobId>,
    ) -> bool {
        crate::export_queue::output_path_in_use(self, output_path, excluding)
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

    /// Claim the first claimable queued job for a runner: mark it
    /// `Running{progress01: 0.0}` and return its id and a cloned
    /// [`ExportSettings`] (the thread must not hold the lock while the
    /// runner executes, hence the clone).
    ///
    /// Output-collision guard (T919, second defense): a queued job whose
    /// `settings.output_path` collides (exact lossy string equality, see
    /// [`output_path_in_use`]) with any currently `Running` job's output
    /// is skipped -- left `Queued`, in place -- and the next queued job
    /// is tried instead. When no job is running this is exactly the old
    /// first-queued claim, so ordinary FIFO order is unchanged.
    ///
    /// Ordering fairness: skipping is a deliberate head-of-line bypass,
    /// not a drop or a reorder -- the skipped job keeps its position in
    /// `jobs` and is reconsidered on every later claim, so once the
    /// running job whose output it collides with reaches a terminal
    /// state (nothing running with that path remains), it is claimable
    /// again, in its original relative order among the jobs that were
    /// not bypassed. A later non-colliding job may therefore overtake an
    /// earlier colliding one for this one claim; that bounded unfairness
    /// is the price of not idling the flight slot behind a job that
    /// cannot safely start yet.
    ///
    /// This picker does NOT by itself enforce queue-wide single-flight
    /// (T973): it never claims a job colliding with a running output,
    /// but it would claim a non-colliding job while another job runs.
    /// The public `run_next_in_background*` runners go through
    /// [`ExportQueue::claim_next_single_flight`], which layers the
    /// has-running refusal on top of this picker under the same lock
    /// hold, so the public claim path remains single-flight exactly as
    /// before; the picker is the guarantee that holds even for a caller
    /// that claims without the single-flight wrapper (or a future
    /// parallel scheduler).
    fn claim_next_queued(&mut self) -> Option<ClaimedJob> {
        let running_paths: Vec<PathBuf> = self
            .jobs
            .iter()
            .filter(|job| matches!(job.state, JobState::Running { .. }))
            .map(|job| job.settings.output_path.clone())
            .collect();
        let job = self.jobs.iter_mut().find(|job| {
            matches!(job.state, JobState::Queued)
                && !running_paths
                    .iter()
                    .any(|path| output_path_eq(path, &job.settings.output_path))
        })?;
        job.state = JobState::Running { progress01: 0.0 };
        Some((job.id, job.settings.clone()))
    }

    /// Single-flight claim used by every public runner (T973): refuses
    /// with `None` -- without claiming or changing any state -- when
    /// another job is already `Running`, otherwise delegates to the
    /// output-collision-aware picker [`ExportQueue::claim_next_queued`].
    ///
    /// Every `run_next_in_background*` caller invokes this while holding
    /// the queue lock (`lock_queue`), so the has-running check and the
    /// `Queued -> Running` flip happen under that same lock hold: two
    /// concurrent claims serialize on the lock and the second necessarily
    /// observes the first's `Running` state. This shared helper is the
    /// one guard point for the injected-closure runner, the
    /// [`ExportRunner`] runner, the native runner
    /// ([`run_next_in_background_native`]), and (via the closure runner)
    /// the no-provider default runner alike.
    fn claim_next_single_flight(&mut self) -> Option<ClaimedJob> {
        if self.has_running_job() {
            return None;
        }
        self.claim_next_queued()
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

/// Per-state job counts for one [`ExportQueue`] (see [`queue_stats`]).
///
/// `total` is the number of jobs in the queue (`queue.jobs.len()`), i.e.
/// the sum of the five per-state counts: every job is in exactly one
/// [`JobState`], so `queued + running + done + failed + cancelled ==
/// total` always holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct QueueStats {
    /// Jobs in [`JobState::Queued`].
    pub queued: usize,
    /// Jobs in [`JobState::Running`]: each running job counts once,
    /// regardless of its `progress01` value.
    pub running: usize,
    /// Jobs in [`JobState::Done`].
    pub done: usize,
    /// Jobs in [`JobState::Failed`].
    pub failed: usize,
    /// Jobs in [`JobState::Cancelled`].
    pub cancelled: usize,
    /// Total jobs in the queue, across all states.
    pub total: usize,
}

/// Count the jobs in `queue` by [`JobState`] (see [`QueueStats`]).
///
/// Pure snapshot query over `queue.jobs`: a [`JobState::Running`] job
/// counts as one running job regardless of its `progress01`, and
/// `total` is `queue.jobs.len()`.
pub fn queue_stats(queue: &ExportQueue) -> QueueStats {
    let mut queued = 0usize;
    let mut running = 0usize;
    let mut done = 0usize;
    let mut failed = 0usize;
    let mut cancelled = 0usize;
    for job in &queue.jobs {
        match job.state {
            JobState::Queued => queued += 1,
            JobState::Running { .. } => running += 1,
            JobState::Done { .. } => done += 1,
            JobState::Failed { .. } => failed += 1,
            JobState::Cancelled => cancelled += 1,
        }
    }
    QueueStats {
        queued,
        running,
        done,
        failed,
        cancelled,
        total: queue.jobs.len(),
    }
}

/// One-line summary label for `queue` (see [`queue_stats`]), composed
/// exactly as:
///
/// `{queued} queued · {running} running · {done} done`
///
/// with ` · {failed} failed` appended only when `failed > 0`, and
/// ` · {cancelled} cancelled` appended only when `cancelled > 0`
/// (in that order). Segments are joined by ` · ` (space, U+00B7
/// MIDDLE DOT, space); the always-present queued/running/done
/// segments appear even at zero, so an empty queue labels as
/// `0 queued · 0 running · 0 done`.
pub fn queue_stats_label(queue: &ExportQueue) -> String {
    let stats = queue_stats(queue);
    let mut label = format!(
        "{} queued · {} running · {} done",
        stats.queued, stats.running, stats.done
    );
    if stats.failed > 0 {
        label.push_str(&format!(" · {} failed", stats.failed));
    }
    if stats.cancelled > 0 {
        label.push_str(&format!(" · {} cancelled", stats.cancelled));
    }
    label
}

/// One-line summary for a [`QueueStats`] snapshot, composed exactly
/// as `{queued} queued · {done} done · {failed} failed` (segments
/// joined by ` · `, space U+00B7 MIDDLE DOT space). All three
/// segments are always present, even at zero -- unlike
/// [`queue_stats_label`], which also carries running/cancelled and
/// omits failed/cancelled at zero -- so callers gate on
/// `stats.total > 0` when an empty queue should show nothing. The
/// `running`, `cancelled` and `total` fields are ignored: this is a
/// pure projection of the three fields it prints, over data
/// [`queue_stats`] already computed (no new tracking).
pub fn queue_summary_line(stats: QueueStats) -> String {
    format!(
        "{} queued · {} done · {} failed",
        stats.queued, stats.done, stats.failed
    )
}

/// Number of jobs in `queue` currently in [`JobState::Queued`]
/// (T1914); convenience delegate to [`queue_stats`]'s `queued`
/// count, so it always agrees with [`queue_stats`] /
/// [`queue_stats_label`].
pub fn queued_count(queue: &ExportQueue) -> usize {
    queue_stats(queue).queued
}

/// Re-queue one failed job so a runner claims it again (T1294):
/// `Failed -> Queued`, in place (queue position, `id`, `settings`
/// and `label` are preserved verbatim).
///
/// Failed-only by design. Returns `true` only for a
/// [`JobState::Failed`] job that is under the retry cap; every other
/// state (`Queued`, `Running { .. }`, `Done { .. }` and `Cancelled`)
/// and unknown ids return `false` with the job untouched. `Cancelled`
/// is deliberately excluded even though it is also terminal:
/// cancellation is an explicit user stop (often of a still-running
/// runner whose late result must stay discarded), so resurrecting it
/// here would fight that intent -- to re-run cancelled work, enqueue
/// a fresh job. A failed job, by contrast, has no live runner (its
/// failure was the runner's terminal write-back), so retrying it is
/// purely "run this again".
///
/// Clearing: [`ExportJob`] has no separate error, progress, or
/// timestamp fields -- the error lives in `Failed { error }` and
/// progress in `Running { progress01 }` -- so assigning `Queued`
/// discards the recorded error (and any progress is gone with the
/// prior `Running` state; the next claim restarts at
/// `Running { progress01: 0.0 }`). There are no started/finished
/// timestamps on the job to reset. The separate
/// [`ExportJob::warning`] field (T1451) is explicitly cleared to
/// `None` on a successful retry, so a stale fallback notice from
/// the failed run cannot surface on the re-queued job; a refused
/// retry (wrong state, unknown id, or at the cap) leaves it
/// untouched along with everything else.
///
/// Attempts cap: a successful retry increments `job.attempts` by
/// one; once `attempts` reaches [`MAX_JOB_ATTEMPTS`] further retries
/// return `false` and leave the job `Failed` (error, attempts and
/// warning unchanged). `attempts` counts successful retries, not
/// runs (the claim path does not increment it).
///
/// Collision-guard interaction: a terminal job does not block its
/// `settings.output_path`, but a retried job is `Queued` again, so
/// it blocks that path exactly like any queued job
/// ([`output_path_in_use`] / [`enqueue_checked`] treat it as in use,
/// and the claim picker skips queued colliders against a `Running`
/// job). Retry creates no bypass around the T919 guard, and it
/// cannot resurrect a cancelled-then-cleared job, because clearance
/// removes the job itself (unknown id -> `false`).
///
/// Method form: [`ExportQueue::retry_job`].
pub fn retry_job(queue: &mut ExportQueue, id: ExportJobId) -> bool {
    let Some(job) = queue.jobs.iter_mut().find(|job| job.id == id) else {
        return false;
    };
    if !matches!(job.state, JobState::Failed { .. }) {
        return false;
    }
    if job.attempts >= MAX_JOB_ATTEMPTS {
        return false;
    }
    job.attempts += 1;
    job.warning = None;
    job.state = JobState::Queued;
    true
}

/// Re-queue every retryable [`JobState::Failed`] job in `queue` (see
/// [`retry_job`] for the per-job rules, including the
/// [`MAX_JOB_ATTEMPTS`] cap) and return how many jobs were re-queued.
/// Jobs at the cap and jobs in every other state are left untouched
/// and are not counted. Queue order is preserved (retries are
/// in-place state flips, not moves to the back).
///
/// Method form: [`ExportQueue::retry_all_failed`].
pub fn retry_all_failed(queue: &mut ExportQueue) -> usize {
    let failed_ids: Vec<ExportJobId> = queue
        .jobs
        .iter()
        .filter(|job| matches!(job.state, JobState::Failed { .. }))
        .map(|job| job.id)
        .collect();
    let mut retried = 0;
    for id in failed_ids {
        if retry_job(queue, id) {
            retried += 1;
        }
    }
    retried
}

/// Cancel every [`JobState::Queued`] job in `queue` (T2119) and return
/// how many jobs were cancelled, delegating each cancellation to the
/// per-job [`ExportQueue::cancel`].
///
/// Queued-only by design, enforced *before* delegating: snapshot the
/// ids of the jobs that are `Queued` at entry, then call
/// `queue.cancel(id)` for each snapshotted id and count the `true`
/// returns. The pre-filter is load-bearing, not redundant --
/// [`ExportQueue::cancel`] cancels a queued *or running* job (its
/// state half flips both to [`JobState::Cancelled`]; the process half
/// for a running job is the runner flag via [`cancel_export`]), so
/// calling it blindly on every job would also cancel `Running` jobs.
/// Restricting the snapshot to `Queued` compat-preserves every other
/// state untouched:
///
/// - [`JobState::Running`] jobs keep their exact progress -- they are
///   never passed to `cancel`, and no runner cancel flag is set here;
///   to stop a running job, use [`ExportQueue::cancel`] together with
///   [`cancel_export`] as appropriate;
/// - terminal jobs (`Done` / `Failed` / `Cancelled`) are likewise
///   never passed to `cancel` (which would refuse them anyway) and
///   keep their path / error / state verbatim.
///
/// Queue order and length are preserved (cancellations are in-place
/// state flips, not removals), and the call is idempotent: a second
/// call returns `0` because the formerly queued jobs are now
/// `Cancelled` and no longer match the pre-filter. An empty queue, or
/// one with no queued jobs, returns `0` and changes nothing.
///
/// Method form: [`ExportQueue::cancel_all_queued`].
pub fn cancel_all_queued(queue: &mut ExportQueue) -> usize {
    let queued_ids: Vec<ExportJobId> = queue
        .jobs
        .iter()
        .filter(|job| matches!(job.state, JobState::Queued))
        .map(|job| job.id)
        .collect();
    let mut cancelled = 0;
    for id in queued_ids {
        if queue.cancel(id) {
            cancelled += 1;
        }
    }
    cancelled
}

/// Record (or clear) the non-fatal warning on one job (T1451):
/// replace `job.warning` with `warning` (`None` clears it) and
/// return `true`.
///
/// Deliberately permissive about state: warnings are expected to
/// surface on [`JobState::Done`] jobs (fallback notices from a run
/// that still succeeded, e.g. loudnorm falling back), but this
/// helper accepts *any* existing job -- `Queued`, `Running { .. }`,
/// `Done { .. }`, `Failed { .. }` or `Cancelled` -- so a caller or
/// runner can record the notice whenever it learns of it, before or
/// after the terminal write-back. The only refusal is an unknown
/// id, which returns `false` and changes nothing. Setting a warning
/// never changes the job's state, settings, label or `attempts`.
/// A successful [`retry_job`] clears the warning again.
///
/// Method form: [`ExportQueue::set_warning`].
pub fn set_warning(
    queue: &mut ExportQueue,
    id: ExportJobId,
    warning: Option<String>,
) -> bool {
    let Some(job) = queue.jobs.iter_mut().find(|job| job.id == id) else {
        return false;
    };
    job.warning = warning;
    true
}

/// The warning recorded on one job (T1451), if any: `Some(text)`
/// when the job exists and a warning was set via [`set_warning`]
/// (or restored from a snapshot), `None` when the job carries no
/// warning -- and also for an unknown id, which this query cannot
/// distinguish from "no warning" (use [`ExportQueue::get`] when
/// that distinction matters).
///
/// Method form: [`ExportQueue::job_warning`].
pub fn job_warning(queue: &ExportQueue, id: ExportJobId) -> Option<&str> {
    queue.get(id).and_then(|job| job.warning.as_deref())
}

/// Record (or clear) one job's loudness target (T2723): stores
/// `loudness_target_lufs` / `loudness_true_peak` verbatim on the job
/// (see [`ExportJob::loudness_target_lufs`]); returns `false` --
/// changing nothing -- only for an unknown id. Setting a target
/// never changes the job's state, settings, label, `attempts` or
/// `warning`, and a successful [`retry_job`] preserves it (unlike
/// the warning, the target is re-export intent, not a run outcome).
/// Persisted via [`ExportJobSnapshot`].
///
/// Method form: [`ExportQueue::set_loudness_target`].
pub fn set_loudness_target(
    queue: &mut ExportQueue,
    id: ExportJobId,
    loudness_target_lufs: Option<f64>,
    loudness_true_peak: Option<f64>,
) -> bool {
    let Some(job) = queue.jobs.iter_mut().find(|job| job.id == id) else {
        return false;
    };
    job.loudness_target_lufs = loudness_target_lufs;
    job.loudness_true_peak = loudness_true_peak;
    true
}

/// One job's recorded loudness target (T2723): `Some((target,
/// true_peak))` when the job exists (either element may itself be
/// `None`, meaning the legacy default for that leg), `None` for an
/// unknown id.
///
/// Method form: [`ExportQueue::job_loudness_target`].
pub fn job_loudness_target(
    queue: &ExportQueue,
    id: ExportJobId,
) -> Option<JobLoudnessTarget> {
    queue
        .get(id)
        .map(|job| (job.loudness_target_lufs, job.loudness_true_peak))
}

/// Record (or replace) one job's frozen caption-track pick
/// (T3075): sanitizes `caption_track_id` first (trim/cap at
/// `crate::captions::MAX_CAPTION_TRACK_FILTER_LEN` chars,
/// empty/blank -> `None`, the panel-filter rule shared with
/// [`NativeExportPlan::with_caption_track_id`]), then stores it
/// on the job and marks the pick recorded
/// ([`ExportJob::caption_track_recorded`]) -- so recording an
/// all-tracks (`None`) pick freezes that intent distinctly from
/// a legacy job no pick was ever recorded on. Returns `false` --
/// changing nothing -- only for an unknown id. Setting a pick
/// never changes the job's state, settings, label, `attempts` or
/// `warning`, and a successful [`retry_job`] preserves it (like
/// the loudness target, the pick is re-export intent, not a run
/// outcome). Persisted via [`ExportJobSnapshot`]. There is no
/// un-record form: a later call replaces the frozen pick
/// (including with the all-tracks `None`).
///
/// Method form: [`ExportQueue::set_caption_track_id`].
pub fn set_caption_track_id(
    queue: &mut ExportQueue,
    id: ExportJobId,
    caption_track_id: Option<String>,
) -> bool {
    let Some(job) = queue.jobs.iter_mut().find(|job| job.id == id) else {
        return false;
    };
    job.caption_track_id =
        sanitize_caption_track_id(caption_track_id.as_deref());
    job.caption_track_recorded = true;
    true
}

/// One job's frozen caption-track pick (T3075):
/// `Some(Some(id))` when a single-track pick was recorded,
/// `Some(None)` when an all-tracks pick was recorded, and the
/// outer `None` when the job carries no recorded pick (unknown
/// id, or a legacy job no pick was ever recorded on -- a queued
/// drain falls back to the panel's live filter for those).
///
/// Method form: [`ExportQueue::job_caption_track_pick`].
pub fn job_caption_track_pick(
    queue: &ExportQueue,
    id: ExportJobId,
) -> JobCaptionTrackPick {
    queue
        .get(id)
        .and_then(|job| {
            job.caption_track_recorded
                .then_some(job.caption_track_id.clone())
        })
}

/// Whether any job in `queue` is [`JobState::Running`].
///
/// Free-function form of [`ExportQueue::has_running_job`] for callers
/// holding a plain `&ExportQueue`. This is a snapshot query only: the
/// authoritative single-flight decision is made inside the claim,
/// under the queue lock, so a `false` here followed by a separate
/// `run_next_in_background*` call is not a race-free reservation (the
/// claim re-checks under the same lock hold and returns `None` if a
/// job started running in between).
pub fn has_running_job(queue: &ExportQueue) -> bool {
    queue.has_running_job()
}

/// The id of the first [`JobState::Running`] job in `queue`, if any
/// (see [`has_running_job`] for the snapshot caveat).
pub fn running_job_id(queue: &ExportQueue) -> Option<ExportJobId> {
    queue.running_job_id()
}

/// Whether any job in `queue` is [`JobState::Queued`] (T2091).
///
/// Pure snapshot query: unlike [`peek_next_queued_id`], this does not
/// consult the single-flight slot, so it stays `true` for a queued job
/// waiting behind a `Running` job.
pub fn has_queued_jobs(queue: &ExportQueue) -> bool {
    queue
        .jobs
        .iter()
        .any(|job| matches!(job.state, JobState::Queued))
}

/// The id of the job `claim_next_single_flight` would claim next,
/// without claiming it (T2091).
///
/// Mirrors the single-flight claim eligibility exactly: `None` when
/// any job is [`JobState::Running`] (the flight slot is taken), even
/// if a job is [`JobState::Queued`]; otherwise the first `Queued`
/// job in queue order, or `None` when nothing is queued. When
/// nothing is running the claim's output-collision picker cannot
/// skip the front of the line, so this first-queued id is exactly
/// the id a claim would take.
///
/// This is stricter than [`ExportQueue::next_queued`], which reports
/// the first queued job regardless of a running job. Snapshot only
/// (see [`has_running_job`] for the race caveat): the authoritative
/// check remains the one the claim makes under the queue lock, and
/// this peek never mutates `queue`.
pub fn peek_next_queued_id(queue: &ExportQueue) -> Option<ExportJobId> {
    if queue.has_running_job() {
        return None;
    }
    queue
        .jobs
        .iter()
        .find(|job| matches!(job.state, JobState::Queued))
        .map(|job| job.id)
}

/// The first job in `queue` with `id`, in queue order, if any (T2032).
///
/// State-agnostic: jobs in every [`JobState`] (`Queued`, `Running`,
/// `Done`, `Failed` and `Cancelled`) match exactly like any other, and
/// an unknown `id` returns `None`. Free-function form of
/// [`ExportQueue::get`] for callers holding a plain `&ExportQueue`;
/// if duplicate ids were pushed into `jobs` by hand, the first match
/// in queue order is returned.
pub fn job_by_id(queue: &ExportQueue, id: ExportJobId) -> Option<&ExportJob> {
    queue.get(id)
}

/// The index in `queue.jobs` of the first job with `id`, if any
/// (T2032): `Some(index)` guarantees `queue.jobs[index].id == id` and
/// that no earlier job carries the same id.
///
/// State-agnostic like [`job_by_id`]: jobs in every [`JobState`] match,
/// and an unknown `id` (or an empty queue) returns `None`.
pub fn job_index_by_id(queue: &ExportQueue, id: ExportJobId) -> Option<usize> {
    queue.jobs.iter().position(|job| job.id == id)
}

/// The first job in `queue` with `id`, in queue order, mutably, if any
/// (T2032): the mutable counterpart of [`job_by_id`], state-agnostic
/// like it -- mutations through the returned reference are visible to
/// later [`job_by_id`] lookups. An unknown `id` (or an empty queue)
/// returns `None` and leaves `queue` untouched; if duplicate ids were
/// pushed into `jobs` by hand, only the first match is reachable here.
pub fn job_by_id_mut(queue: &mut ExportQueue, id: ExportJobId) -> Option<&mut ExportJob> {
    queue.jobs.iter_mut().find(|job| job.id == id)
}

/// One-row display summary of one [`ExportJob`] (see [`jobs_snapshot`]):
/// the job's id and label verbatim, its [`JobState`] rendered by
/// [`job_state_label`], and its retry count ([`ExportJob::attempts`]).
/// Owned strings, so a panel can hold a snapshot after the queue moves
/// on; the job's `settings` and `warning` are deliberately not carried.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportJobSummary {
    /// Queue-allocated identity of the summarized job (see [`ExportJobId`]).
    pub id: ExportJobId,
    /// The job's display label, verbatim (see [`ExportJob::label`]).
    pub label: String,
    /// [`job_state_label`] of the job's state at snapshot time.
    pub state_label: String,
    /// How many times the job was successfully re-queued after a
    /// failure (see [`ExportJob::attempts`]).
    pub attempts: u32,
}

/// Display label for one [`JobState`], exactly:
///
/// - [`JobState::Queued`] -> `"Queued"`;
/// - [`JobState::Running`] -> `"Running {pct:.0}%"`, where
///   `pct = clamp_progress01(progress01) * 100.0` -- so `0.0` reads
///   `"Running 0%"`, `0.5` reads `"Running 50%"` and `1.0` reads
///   `"Running 100%"` (the `{:.0}` formatting rounds to the nearest
///   whole percent), and the [`clamp_progress01`] clamp documented
///   on [`JobState::Running`] is re-applied here, so a hand-built
///   out-of-range `progress01` reads as `0%`/`100%` and a non-finite
///   one as `0%`;
/// - [`JobState::Done`] -> `"Done"` (the output `path` is not shown);
/// - [`JobState::Failed`] -> `"Failed"` (the `error` text is not shown);
/// - [`JobState::Cancelled`] -> `"Cancelled"`.
pub fn job_state_label(state: &JobState) -> String {
    match state {
        JobState::Queued => "Queued".to_string(),
        JobState::Running { progress01 } => {
            format!("Running {:.0}%", clamp_progress01(*progress01) * 100.0)
        }
        JobState::Done { .. } => "Done".to_string(),
        JobState::Failed { .. } => "Failed".to_string(),
        JobState::Cancelled => "Cancelled".to_string(),
    }
}

/// Snapshot of every job in `queue`, in queue order (T2044): one
/// [`ExportJobSummary`] per job in `queue.jobs`, carrying its `id`,
/// verbatim `label`, [`job_state_label`] of its current state, and
/// `attempts`. An empty queue yields an empty vec.
///
/// Pure snapshot query: `queue` is only read (labels are cloned into
/// the summaries), so later queue mutations do not affect the returned
/// vec, and holding summaries grants no access back into the queue.
pub fn jobs_snapshot(queue: &ExportQueue) -> Vec<ExportJobSummary> {
    queue
        .jobs
        .iter()
        .map(|job| ExportJobSummary {
            id: job.id,
            label: job.label.clone(),
            state_label: job_state_label(&job.state),
            attempts: job.attempts,
        })
        .collect()
}

/// Terminal outcome of one claimed job, handed to
/// [`finish_job_and_claim_next`] (T1993). It mirrors the three terminal
/// [`JobState`] variants and is translated onto the existing per-job
/// write-backs (`finish_claimed` for `Done` / `Failed`, and
/// `finish_as_cancelled` for `Cancelled`) -- there is no separate
/// outcome-to-state assignment anywhere else.
#[derive(Debug, Clone, PartialEq)]
pub enum JobOutcome {
    /// The runner succeeded: `Running` -> [`JobState::Done`].
    Done {
        /// Produced output file.
        path: PathBuf,
    },
    /// The runner returned an error: `Running` -> [`JobState::Failed`].
    Failed {
        /// Human-readable failure message from the runner.
        error: String,
    },
    /// The run was cancelled: `Running` -> [`JobState::Cancelled`].
    Cancelled,
}

/// Finish one job and claim the next queued job (T1993): apply the
/// terminal transition for `outcome` to `job_id`, then claim the next
/// job single-flight and return the claimed job's id.
///
/// The transition reuses the existing per-job write-backs verbatim --
/// this helper contains no state-assignment logic of its own:
/// `Done { path }` and `Failed { error }` go through `finish_claimed`
/// as `Ok(path)` / `Err(error)`, and `Cancelled` goes through
/// `finish_as_cancelled` (the [`ExportRunner`] write-back). Those
/// write-backs act only on a job that is still [`JobState::Running`],
/// so:
///
/// - a `Running` job becomes the terminal state for `outcome`;
/// - an already-terminal job (`Done` / `Failed` / `Cancelled`) is
///   left untouched -- its original state (path / error) is preserved,
///   never overwritten by a late outcome;
/// - an unknown `job_id` touches nothing (no job is created or
///   removed);
/// - a [`JobState::Queued`] job is likewise not finished by these
///   write-backs (they write back claimed jobs only). Pass a claimed
///   `Running` job -- or an already-terminal / unknown id whose late
///   write-back is discarded -- not a queued one; to stop queued work
///   outright use [`ExportQueue::cancel`].
///
/// The claim is then evaluated regardless of whether the transition
/// above applied (running, already-terminal, unknown, or queued), via
/// the shared `claim_next_single_flight` guard, and its result is
/// returned as `Option<ExportJobId>` (the claim's cloned
/// `ExportSettings` is discarded -- read the claimed job back with
/// [`ExportQueue::get`] if needed): when any job is
/// [`JobState::Running`] (e.g. another job is still running) the
/// claim refuses with `None` and leaves every queued job untouched;
/// otherwise the first claimable queued job flips
/// `Queued -> Running { progress01: 0.0 }` and `Some(id)` is returned,
/// or `None` when nothing is queued. In particular, finishing the
/// sole running job with nothing behind it returns `None` (the job is
/// still terminal), and an unknown or already-terminal `job_id` still
/// claims the next job whenever nothing is running -- both pinned by
/// the tests below.
///
/// Atomicity: both steps happen under the caller's `&mut ExportQueue`
/// borrow, so for a shared `Arc<Mutex<ExportQueue>>` hold the queue
/// lock across this call and finish-plus-claim is a single lock hold
/// no other claimant can interleave with.
pub fn finish_job_and_claim_next(
    queue: &mut ExportQueue,
    job_id: ExportJobId,
    outcome: JobOutcome,
) -> Option<ExportJobId> {
    match outcome {
        JobOutcome::Done { path } => queue.finish_claimed(job_id, Ok(path)),
        JobOutcome::Failed { error } => queue.finish_claimed(job_id, Err(error)),
        JobOutcome::Cancelled => queue.finish_as_cancelled(job_id),
    }
    queue
        .claim_next_single_flight()
        .map(|(claimed_id, _settings)| claimed_id)
}

/// Exact output-path equality for the collision guards (T919): lossy
/// UTF-8 string equality of the two paths (`a/b.mp4` equals only
/// `a/b.mp4`). Deliberately no canonicalization, case folding, or
/// separator/`./` normalization -- alias spellings of one file do not
/// collide here, so callers that build paths from several sources
/// should normalize them before enqueueing if they need semantic
/// equality. This matches how the dialog clones one
/// [`ExportSettings`] verbatim into the queue, which is the duplicate
/// the guard exists to stop.
fn output_path_eq(left: &Path, right: &Path) -> bool {
    &*left.to_string_lossy() == &*right.to_string_lossy()
}

/// Whether any job in `queue` is already queued or running for
/// `output_path` (T919): true iff some [`JobState::Queued`] or
/// [`JobState::Running`] job other than `excluding` has
/// `settings.output_path` exactly equal to `output_path` (lossy string
/// equality, see `output_path_eq`). Terminal jobs (`Done` / `Failed` /
/// `Cancelled`) never count, so a finished render's path can be reused
/// for a fresh encode. `excluding` names the one job to ignore (e.g.
/// re-checking a job against its own queue without matching itself);
/// `None` (or an id not present) excludes nothing.
///
/// Snapshot caveat, as with [`has_running_job`]: this is a read-only
/// query; a `false` here is not a reservation, because another thread
/// may enqueue the same path before the caller acts. The authoritative
/// check-and-enqueue is [`enqueue_checked`], which the caller invokes
/// on `&mut ExportQueue` (under the queue lock, for a shared queue), so
/// the check and the push are atomic against other enqueues.
pub fn output_path_in_use(
    queue: &ExportQueue,
    output_path: &str,
    excluding: Option<ExportJobId>,
) -> bool {
    queue.jobs.iter().any(|job| {
        !matches!(excluding, Some(id) if id == job.id)
            && matches!(job.state, JobState::Queued | JobState::Running { .. })
            && output_path_eq(&job.settings.output_path, Path::new(output_path))
    })
}

/// Checked enqueue (T919): append `job` to `queue` and return its id
/// only when no queued or running job already uses
/// `job.settings.output_path` (exact lossy string equality against
/// `settings.output_path`, see [`output_path_in_use`]). On collision
/// nothing is pushed (the queue, including its id counter, is
/// unchanged) and the error is exactly
/// `output path already queued/running: {path}` with `{path}` the
/// rejected job's `settings.output_path` display form. Terminal jobs
/// do not block, so the same path may be enqueued again once the
/// earlier job is `Done` / `Failed` / `Cancelled`.
///
/// Id handling mirrors the push the caller built: `job.id` is kept as
/// supplied (the common case is a caller-allocated unique id, or
/// `ExportJobId(0)` for "let the queue decide"), except that
/// `ExportJobId(0)` -- never issued by the allocator, which starts at
/// 1 -- or an id already present in the queue is replaced with a
/// freshly [`ExportQueue::enqueue`]-allocated id, so ids in the queue
/// stay unique. Always use the returned id, not necessarily `job.id`.
/// The job is pushed as supplied otherwise (its settings, label and
/// state verbatim; freshly built jobs are [`JobState::Queued`]).
///
/// Call this instead of [`ExportQueue::enqueue`] wherever a new export
/// is added to a live queue (integrators: switch your enqueue sites to
/// this checked form and surface the `Err` to the user): two jobs
/// accepted here can never be queued/running for the same output at
/// once, so concurrent ffmpeg `-y` encodes cannot truncate each
/// other's file. [`ExportQueue::enqueue`] remains, unchanged and
/// unchecked, for existing callers (the export dialog, T846) that have
/// not switched yet. For a shared `Arc<Mutex<ExportQueue>>`, hold the
/// queue lock across this call so check-and-push stays atomic.
pub fn enqueue_checked(
    queue: &mut ExportQueue,
    mut job: ExportJob,
) -> Result<ExportJobId, String> {
    let output_path = job.settings.output_path.to_string_lossy().into_owned();
    if output_path_in_use(queue, &output_path, None) {
        return Err(format!(
            "output path already queued/running: {}",
            job.settings.output_path.display()
        ));
    }
    if job.id.0 == 0 || queue.get(job.id).is_some() {
        job.id = queue.allocate_id();
    }
    let id = job.id;
    queue.jobs.push(job);
    Ok(id)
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

// Queue persistence (MIGRATION 3.10.5): queue STATE only -- jobs (id,
// label, settings, state, retry attempts, warning) plus the `next_id`
// allocator counter. Runners,
// threads, cancel flags, and the `Arc<Mutex<...>>` wrapper the app holds
// are transient runtime objects and are never serialized; a restored
// queue is a plain `ExportQueue` the caller wraps again.
//
// DTO decision: `ExportSettings` / `ExportFormat` (`crate::export`, not
// editable from here) carry no serde derives, and deriving on
// `ExportJob` / `ExportQueue` would require them, so persistence goes
// through the local shadow DTOs below (`ExportSettingsSnapshot`,
// `JobStateSnapshot`, `ExportJobSnapshot`, plus the private
// `ExportQueueSnapshot` envelope), mapped both ways. No derives are
// added to the live types: the on-disk format stays stable even if the
// in-memory shapes evolve, and incompatible format changes bump
// `EXPORT_QUEUE_SNAPSHOT_VERSION`.

/// Version of the persisted export-queue snapshot written by
/// [`queue_to_json`] / [`save_queue_to_path`] and required by
/// [`queue_from_json`] / [`load_queue_from_path`]. Bump when the DTO
/// shape changes incompatibly; loaders reject any other version.
/// The T1294 `attempts` field on [`ExportJobSnapshot`] is a
/// compatible extension (older snapshots load it as `0` via
/// `#[serde(default)]`, and older loaders ignore the extra key), so
/// it does not bump this version. The T1451 `warning` field is the
/// same kind of compatible extension (older snapshots load it as
/// `None` via `#[serde(default)]`), so it does not bump this
/// version either. The T2330 `sei_embed` field on
/// [`ExportSettingsSnapshot`] is the same kind of compatible
/// extension (`#[serde(default)]` restores `false`). The T2569
/// `burn_in_captions` field is the same kind of compatible extension.
/// The T2723 loudness target fields on [`ExportJobSnapshot`] are the
/// same kind of compatible extension (`#[serde(default)]` restores
/// `None`, and `None` is omitted from written JSON). The T3075
/// frozen caption-track pick fields on [`ExportJobSnapshot`] are
/// the same kind of compatible extension (`#[serde(default)]`
/// restores `None`/`false`, and both keys are omitted for a job
/// with no recorded pick).
pub const EXPORT_QUEUE_SNAPSHOT_VERSION: u32 = 1;

/// Persisted shadow of [`ExportSettings`]: every field copied verbatim,
/// except `output_path` (a lossy UTF-8 string, the same convention as
/// [`editor_core_ctx_for_settings`]) and `format` (the
/// [`ExportFormat::as_str`] name: `"mp4"` or `"mkv"`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExportSettingsSnapshot {
    /// Lossy UTF-8 form of `ExportSettings::output_path`.
    pub output_path: String,
    /// Frame width in pixels.
    pub width: u32,
    /// Frame height in pixels.
    pub height: u32,
    /// Frames per second.
    pub fps: f64,
    /// Video bitrate in kbit/s.
    pub video_bitrate_kbps: u32,
    /// Audio bitrate in kbit/s (`0` = ffmpeg default; see
    /// [`ExportSettings`]).
    pub audio_bitrate_kbps: u32,
    /// Container name ([`ExportFormat::as_str`]: `"mp4"` or `"mkv"`).
    pub format: String,
    /// Whether stage `'sei'` embeds draft CEA-608 SEI captions
    /// (T2330; see [`ExportSettings::sei_embed`]). Compatible
    /// extension: snapshots written before this field existed
    /// restore as `false`.
    #[serde(default)]
    pub sei_embed: bool,
    /// Whether stage `'video'` burns captions in (T2569; see
    /// [`ExportSettings::burn_in_captions`]). Compatible extension:
    /// snapshots written before this field existed restore as
    /// `false`. (Unlike the snapshot, the live `ExportSettings`
    /// derives serde directly since T2569 — this DTO remains the
    /// persisted queue format regardless.)
    #[serde(default)]
    pub burn_in_captions: bool,
}

impl ExportSettingsSnapshot {
    /// Snapshot every field of `settings` (`output_path` lossily, via
    /// `to_string_lossy`, matching [`editor_core_ctx_for_settings`]).
    pub fn from_settings(settings: &ExportSettings) -> Self {
        Self {
            output_path: settings.output_path.to_string_lossy().into_owned(),
            width: settings.width,
            height: settings.height,
            fps: settings.fps,
            video_bitrate_kbps: settings.video_bitrate_kbps,
            audio_bitrate_kbps: settings.audio_bitrate_kbps,
            format: settings.format.as_str().to_string(),
            sei_embed: settings.sei_embed,
            burn_in_captions: settings.burn_in_captions,
        }
    }

    /// The live settings for this snapshot. Errs on an unknown
    /// `format` name (anything but `"mp4"` / `"mkv"`) instead of
    /// guessing a container.
    pub fn to_settings(&self) -> Result<ExportSettings, String> {
        let format = match self.format.as_str() {
            "mp4" => ExportFormat::Mp4,
            "mkv" => ExportFormat::Mkv,
            other => {
                return Err(format!(
                    "unsupported export format \"{other}\" in persisted export queue \
                     (supported formats: \"mp4\", \"mkv\")"
                ));
            }
        };
        Ok(ExportSettings {
            output_path: PathBuf::from(&self.output_path),
            width: self.width,
            height: self.height,
            fps: self.fps,
            video_bitrate_kbps: self.video_bitrate_kbps,
            audio_bitrate_kbps: self.audio_bitrate_kbps,
            format,
            sei_embed: self.sei_embed,
            burn_in_captions: self.burn_in_captions,
        })
    }
}

/// Persisted shadow of [`JobState`] (`Done.path` as a lossy UTF-8
/// string). The JSON shape is serde's externally-tagged enum form:
/// `"Queued"`, `{"Running": {"progress01": ...}}`, etc.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum JobStateSnapshot {
    /// Waiting its turn in the queue.
    Queued,
    /// Mid-encode at save time; restored as [`JobState::Queued`] (see
    /// [`JobStateSnapshot::to_state`]).
    Running {
        /// Fraction complete at save time, clamped to `0.0..=1.0`.
        progress01: f32,
    },
    /// Finished successfully at save time.
    Done {
        /// Lossy UTF-8 form of the produced output path.
        path: String,
    },
    /// The runner returned an error.
    Failed {
        /// Human-readable failure message from the runner.
        error: String,
    },
    /// Cancelled while queued or running.
    Cancelled,
}

impl JobStateSnapshot {
    /// Snapshot `state` faithfully (a running job stays `Running` in
    /// the file, with its progress clamped like
    /// [`ExportQueue::set_progress`]); the restart-as-queued recovery
    /// is a load-side decision in [`JobStateSnapshot::to_state`].
    pub fn from_state(state: &JobState) -> Self {
        match state {
            JobState::Queued => Self::Queued,
            JobState::Running { progress01 } => Self::Running {
                progress01: clamp_progress01(*progress01),
            },
            JobState::Done { path } => Self::Done {
                path: path.to_string_lossy().into_owned(),
            },
            JobState::Failed { error } => Self::Failed {
                error: error.clone(),
            },
            JobState::Cancelled => Self::Cancelled,
        }
    }

    /// The live state for a restored job.
    ///
    /// Restore semantics: `Running` becomes [`JobState::Queued`] -- an
    /// interrupted encode RESTARTS from the first frame when the job
    /// runs again; it never resumes mid-encode (a pipe encode has no
    /// resumable state, and the runner overwrites the partial output
    /// with `-y`). Queued and the terminal states (`Done` / `Failed` /
    /// `Cancelled`) restore exactly as saved.
    pub fn to_state(&self) -> JobState {
        match self {
            Self::Queued | Self::Running { .. } => JobState::Queued,
            Self::Done { path } => JobState::Done {
                path: PathBuf::from(path),
            },
            Self::Failed { error } => JobState::Failed {
                error: error.clone(),
            },
            Self::Cancelled => JobState::Cancelled,
        }
    }
}

/// `serde` skip predicate for [`ExportJobSnapshot::caption_track_recorded`]
/// (T3075; the `crate::export` `bool_is_false` precedent): an
/// unrecorded job's snapshot carries no key for the flag, and a
/// missing key restores as the `false` (legacy) pick state.
fn bool_is_false(value: &bool) -> bool {
    !*value
}

/// Persisted shadow of one [`ExportJob`]: id, label, settings snapshot,
/// state snapshot, retry count, warning, and the T3075 frozen
/// caption-track pick. Mapped both ways by
/// [`ExportJobSnapshot::from_job`] / [`ExportJobSnapshot::to_job`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExportJobSnapshot {
    /// Queue-allocated identity (the `u64` inside [`ExportJobId`]).
    pub id: u64,
    /// Display label, verbatim.
    pub label: String,
    /// Settings snapshot (see [`ExportSettingsSnapshot`]).
    pub settings: ExportSettingsSnapshot,
    /// State snapshot (see [`JobStateSnapshot`]).
    pub state: JobStateSnapshot,
    /// Successful `retry_job` re-queues so far ([`ExportJob::attempts`]).
    /// `0` in snapshots written before T1294; `#[serde(default)]`
    /// keeps those loading.
    #[serde(default)]
    pub attempts: u32,
    /// Optional non-fatal notice ([`ExportJob::warning`], T1451).
    /// `None` in snapshots written before T1451 (which carry
    /// `attempts` but no `warning` key); `#[serde(default)]` keeps
    /// those loading.
    #[serde(default)]
    pub warning: Option<String>,
    /// Caller loudness target in LUFS ([`ExportJob::loudness_target_lufs`],
    /// T2723). `None` in snapshots written before T2723 (which carry
    /// no loudness-target keys); `#[serde(default)]` keeps those
    /// loading, and `skip_serializing_if` keeps `None` out of
    /// written JSON entirely (the pre-T2723 bytes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loudness_target_lufs: Option<f64>,
    /// Caller true-peak ceiling in dBTP
    /// ([`ExportJob::loudness_true_peak`], T2723); same
    /// back-compat/omission rules as
    /// [`Self::loudness_target_lufs`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loudness_true_peak: Option<f64>,
    /// Frozen caption-track pick ([`ExportJob::caption_track_id`],
    /// T3075). `None` in snapshots written before T3075 (which carry
    /// no caption-track keys); `#[serde(default)]` keeps those
    /// loading, and `skip_serializing_if` keeps `None` out of
    /// written JSON entirely (the pre-T3075 bytes -- an all-tracks
    /// recorded pick is carried by the recorded flag alone, below).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caption_track_id: Option<String>,
    /// Whether a pick was recorded ([`ExportJob::caption_track_recorded`],
    /// T3075); same back-compat/omission rules as
    /// [`Self::caption_track_id`] (`false` restores the legacy
    /// live-panel fallback on drain, `true` pins the recorded
    /// pick -- including a recorded all-tracks `None`).
    #[serde(default, skip_serializing_if = "bool_is_false")]
    pub caption_track_recorded: bool,
}

impl ExportJobSnapshot {
    /// Snapshot `job` (the source job is not mutated).
    pub fn from_job(job: &ExportJob) -> Self {
        Self {
            id: job.id.0,
            label: job.label.clone(),
            settings: ExportSettingsSnapshot::from_settings(&job.settings),
            state: JobStateSnapshot::from_state(&job.state),
            attempts: job.attempts,
            warning: job.warning.clone(),
            loudness_target_lufs: job.loudness_target_lufs,
            loudness_true_peak: job.loudness_true_peak,
            caption_track_id: job.caption_track_id.clone(),
            caption_track_recorded: job.caption_track_recorded,
        }
    }

    /// The live job for this snapshot, with restore semantics applied
    /// (see [`JobStateSnapshot::to_state`]). Errs only when the
    /// settings snapshot is invalid (unknown container format).
    pub fn to_job(&self) -> Result<ExportJob, String> {
        Ok(ExportJob {
            id: ExportJobId(self.id),
            settings: self.settings.to_settings()?,
            label: self.label.clone(),
            state: self.state.to_state(),
            attempts: self.attempts,
            warning: self.warning.clone(),
            loudness_target_lufs: self.loudness_target_lufs,
            loudness_true_peak: self.loudness_true_peak,
            // Restore-side sanitize backstop (the panel's
            // re-sanitize-on-read rule): a hand-edited snapshot's
            // pick is trimmed/capped/empty-to-`None` like any
            // setter-recorded pick; the recorded flag is verbatim.
            caption_track_id: sanitize_caption_track_id(
                self.caption_track_id.as_deref(),
            ),
            caption_track_recorded: self.caption_track_recorded,
        })
    }
}

/// Versioned envelope around the job snapshots: the persisted form of
/// one [`ExportQueue`] (jobs plus the `next_id` counter). Private --
/// callers use [`queue_to_json`] / [`queue_from_json`] /
/// [`save_queue_to_path`] / [`load_queue_from_path`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct ExportQueueSnapshot {
    /// Snapshot format version ([`EXPORT_QUEUE_SNAPSHOT_VERSION`]).
    version: u32,
    /// The queue's monotonic id allocator counter at save time.
    next_id: u64,
    /// Job snapshots in queue order.
    jobs: Vec<ExportJobSnapshot>,
}

impl ExportQueueSnapshot {
    fn from_queue(queue: &ExportQueue) -> Self {
        Self {
            version: EXPORT_QUEUE_SNAPSHOT_VERSION,
            next_id: queue.next_id,
            jobs: queue.jobs.iter().map(ExportJobSnapshot::from_job).collect(),
        }
    }

    fn to_queue(&self) -> Result<ExportQueue, String> {
        if self.version != EXPORT_QUEUE_SNAPSHOT_VERSION {
            return Err(format!(
                "unsupported export queue snapshot version {} (expected {})",
                self.version, EXPORT_QUEUE_SNAPSHOT_VERSION
            ));
        }
        let mut seen_ids = HashSet::new();
        let mut max_id = 0u64;
        let mut jobs = Vec::with_capacity(self.jobs.len());
        for snapshot in &self.jobs {
            if !seen_ids.insert(snapshot.id) {
                return Err(format!(
                    "duplicate export job id {} in persisted export queue",
                    snapshot.id
                ));
            }
            max_id = max_id.max(snapshot.id);
            jobs.push(snapshot.to_job()?);
        }
        // Ids are never reused, even across a reload: resume the
        // counter past both the persisted value (covers jobs cleared
        // before saving) and every restored id (covers hand-edited
        // snapshots), and never below 1.
        let next_id = self.next_id.max(1).max(max_id.saturating_add(1));
        Ok(ExportQueue { jobs, next_id })
    }
}

/// Serialize queue STATE (jobs with settings/label/state, plus the
/// `next_id` counter) to a JSON string; see the persistence notes at
/// the head of this section. A job that is [`JobState::Running`] at
/// save time is written as running (the file records reality) and is
/// restored as [`JobState::Queued`] by [`queue_from_json`]. Does not
/// mutate `queue`. Paths are persisted lossily (UTF-8 via
/// `to_string_lossy`, like [`editor_core_ctx_for_settings`]).
pub fn queue_to_json(queue: &ExportQueue) -> String {
    let snapshot = ExportQueueSnapshot::from_queue(queue);
    serde_json::to_string_pretty(&snapshot)
        .expect("export queue snapshot serialization cannot fail (plain-data DTO)")
}

/// Parse a snapshot written by [`queue_to_json`] back into an
/// [`ExportQueue`].
///
/// Restore semantics: a job saved mid-encode ([`JobState::Running`])
/// comes back [`JobState::Queued`] -- an interrupted encode restarts
/// from the first frame when it runs again and is NEVER resumed
/// mid-encode (a pipe encode has no resumable state; the runner
/// overwrites any partial output). Queued jobs stay queued and
/// terminal jobs (`Done` with its path, `Failed` with its error
/// message, `Cancelled`) are preserved exactly as saved. The id
/// counter resumes past the persisted value and every restored id, so
/// ids are never reused after a reload.
///
/// Invalid JSON, a missing/unknown snapshot `version`, duplicate job
/// ids, or an unknown settings format are `Err`s -- never panics and
/// never a silently emptied queue. The caller wraps the result in
/// `Arc<Mutex<...>>` again as its app layer requires.
pub fn queue_from_json(json: &str) -> Result<ExportQueue, String> {
    let snapshot: ExportQueueSnapshot =
        serde_json::from_str(json).map_err(|error| format!("invalid export queue JSON: {error}"))?;
    snapshot.to_queue()
}

/// Atomically save queue STATE to `path` as pretty JSON, delegating to
/// [`crate::project_io::save_project`]: the snapshot is serialized to a
/// `serde_json::Value` first, then written/flushed/synced to a temp
/// sibling and renamed over `path` (with a rolling `<path>.bak` backup
/// of any previous non-empty save, and missing parent directories
/// created). A crash or write failure mid-save leaves the previous
/// file intact. Restore semantics are [`queue_from_json`]'s (running
/// jobs reload as queued; terminal jobs preserved).
pub fn save_queue_to_path(queue: &ExportQueue, path: impl AsRef<Path>) -> Result<(), String> {
    let path = path.as_ref();
    let snapshot = ExportQueueSnapshot::from_queue(queue);
    let value = serde_json::to_value(&snapshot)
        .map_err(|error| format!("failed to serialize export queue: {error}"))?;
    crate::project_io::save_project(path, &value)
        .map_err(|error| format!("failed to save export queue to '{}': {error}", path.display()))?;
    Ok(())
}

/// Load queue STATE previously written by [`save_queue_to_path`]: read
/// the file and parse it with [`queue_from_json`] (same restore
/// semantics: running jobs reload as queued and restart from the
/// first frame; terminal jobs preserved). A missing/unreadable file
/// or invalid snapshot content is an `Err` naming the path.
pub fn load_queue_from_path(path: impl AsRef<Path>) -> Result<ExportQueue, String> {
    let path = path.as_ref();
    let text = std::fs::read_to_string(path)
        .map_err(|error| format!("failed to read export queue from '{}': {error}", path.display()))?;
    queue_from_json(&text)
        .map_err(|error| format!("invalid export queue in '{}': {error}", path.display()))
}

/// File name of the persisted queue snapshot inside the config
/// directory (see [`default_queue_path`]).
pub const EXPORT_QUEUE_FILE_NAME: &str = "export-queue.json";

/// Default location of the persisted queue snapshot:
/// `config_dir()/export-queue.json`, beside `settings.json`.
///
/// The directory is resolved with `std::env` only -- no platform or
/// user-directory crates -- which is the same convention `fonts.rs`
/// uses for its per-user directories (`fonts::user_fonts_dir` over
/// its `env_path` helper: blank/whitespace-only values count as
/// unset, and each OS has a native fallback shape). For the queue
/// that resolution is the shared [`crate::settings::config_dir`]:
/// `$OPENREEL_CONFIG_DIR` verbatim when set (non-blank), else
/// `%APPDATA%/OpenEditor`, else `$XDG_CONFIG_HOME/OpenEditor`, else
/// `$HOME/.config/OpenEditor`, else the relative `.config/OpenEditor`
/// fallback -- so on every platform the queue snapshot follows the
/// same convention as (and sits next to) the settings file, and a
/// caller overriding the config dir moves both together. The
/// directory is not created here; [`save_queue_snapshot`] creates
/// missing parents.
///
/// App wiring (follow-up in the app layer, not this file -- startup
/// load plus save-on-change):
///
/// ```text
/// // app.rs startup:
/// let mut queue = load_queue_snapshot(&default_queue_path())
///     .unwrap_or_else(|error| {
///         eprintln!("export queue: {error}; starting with an empty queue");
///         ExportQueue::default()
///     });
/// sanitize_loaded_queue(&mut queue); // load already ran it; idempotent
/// let shared_queue = Arc::new(Mutex::new(queue));
///
/// // after every queue mutation (enqueue/cancel/retry/clear) and
/// // after each runner write-back, persist a snapshot:
/// {
///     let queue = shared_queue.lock().unwrap_or_else(|p| p.into_inner());
///     if let Err(error) = save_queue_snapshot(&default_queue_path(), &queue) {
///         eprintln!("export queue: {error}");
///     }
/// }
/// ```
pub fn default_queue_path() -> PathBuf {
    crate::settings::config_dir().join(EXPORT_QUEUE_FILE_NAME)
}

/// Reset volatile load-time state on a queue that came back from
/// disk (or was assembled by hand): every [`JobState::Running`] job
/// goes back to [`JobState::Queued`], in place.
///
/// Why running jobs restart: `Running { progress01 }` is a volatile
/// marker for a live runner thread, and no runner survives a restart
/// -- an interrupted encode RESTARTS from the first frame when the
/// job is claimed again and is never resumed mid-encode (a pipe
/// encode has no resumable state; the runner overwrites any partial
/// output). Clearing the marker also clears the progress: `Queued`
/// carries no `progress01`, and the next claim re-creates
/// `Running { progress01: 0.0 }`. This is the same rule
/// [`queue_from_json`] already applies on load (via
/// `JobStateSnapshot::to_state`), so on a queue loaded through
/// [`load_queue_snapshot`] this is an idempotent no-op second pass;
/// it matters for queues built/pushed in memory or restored by a
/// future loader that preserves the saved `Running` verbatim.
///
/// Everything else is kept verbatim: queued jobs, terminal jobs
/// (`Done { path }`, `Failed { error }`, `Cancelled`), queue order,
/// and each job's id, label, settings, `attempts` and `warning`.
/// In particular a job whose `settings.output_path` does not exist
/// (or whose parent directory is gone) is KEPT: this function does
/// no filesystem checks -- existence is the runner's pre-spawn
/// validation concern, and dropping such a job here would silently
/// lose queued work whose directory the user may recreate. The id
/// counter (`next_id`) is likewise untouched here; resuming it past
/// restored ids is [`queue_from_json`]'s job.
pub fn sanitize_loaded_queue(queue: &mut ExportQueue) {
    for job in &mut queue.jobs {
        if matches!(job.state, JobState::Running { .. }) {
            job.state = JobState::Queued;
        }
    }
}

/// Atomically save queue STATE to `path` as pretty JSON (the
/// app-facing counterpart of [`save_queue_to_path`]; see
/// [`default_queue_path`] for the startup/save-on-change wiring
/// snippet that consumes this pair).
///
/// Serializes via the existing [`queue_to_json`] DTO, then writes
/// following the `Settings::save_to_path` pattern in
/// `crate::settings` (`settings.rs`): missing parent directories
/// are created, the JSON goes to a sibling `.json.tmp` file, and
/// that temp file is renamed over `path`. Windows `rename` refuses
/// to replace an existing destination, so on a first rename failure
/// the destination is removed and the rename retried once (the
/// `settings.rs` remove-retry); if the retry also fails the temp
/// file is cleaned up best-effort and the first error is returned,
/// named with `path`. A write failure before the rename leaves any
/// previous snapshot at `path` intact.
///
/// Unlike [`save_queue_to_path`] -- which delegates to
/// `crate::project_io::save_project` and keeps a rolling
/// `<path>.bak` of the previous save -- this layer keeps no backup:
/// it is the lightweight per-launch persistence file, and the two
/// helpers intentionally coexist for their different callers.
/// Restore semantics are [`queue_from_json`]'s (running jobs reload
/// as queued; terminal jobs preserved), additionally passed through
/// [`sanitize_loaded_queue`] by [`load_queue_snapshot`].
pub fn save_queue_snapshot(path: &Path, queue: &ExportQueue) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|error| {
                format!(
                    "failed to create export queue directory '{}': {error}",
                    parent.display()
                )
            })?;
        }
    }
    let json = queue_to_json(queue);
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, &json).map_err(|error| {
        format!(
            "failed to write export queue snapshot to '{}': {error}",
            path.display()
        )
    })?;
    match std::fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(first_error) => {
            // Windows `rename` refuses to replace an existing file
            // (the `settings.rs` `save_to_path` remove-retry).
            let _ = std::fs::remove_file(path);
            match std::fs::rename(&tmp, path) {
                Ok(()) => Ok(()),
                Err(_) => {
                    let _ = std::fs::remove_file(&tmp);
                    Err(format!(
                        "failed to save export queue snapshot to '{}': {first_error}",
                        path.display()
                    ))
                }
            }
        }
    }
}

/// Load queue STATE previously written by [`save_queue_snapshot`]
/// from `path`.
///
/// First-run semantics: a missing file (`ErrorKind::NotFound`,
/// including a missing parent directory) is `Ok` with a default
/// empty [`ExportQueue`] (no jobs, next id `ExportJobId(1)`) --
/// unlike [`load_queue_from_path`], where a missing file is an
/// `Err`. This is the startup path: no snapshot yet simply means
/// nothing was ever queued. Any other read failure (permission,
/// path is a directory, ...) is an `Err` naming `path`.
///
/// Malformed content is likewise an `Err` naming `path` -- invalid
/// JSON (including an empty file), an unsupported snapshot
/// `version`, duplicate job ids, or an unknown settings format,
/// via [`queue_from_json`] -- never a silently emptied queue. A
/// successfully parsed queue is passed through
/// [`sanitize_loaded_queue`] before returning (idempotent here:
/// `queue_from_json` already restores saved-running jobs as
/// queued), so the returned queue never contains a `Running` job.
pub fn load_queue_snapshot(path: &Path) -> Result<ExportQueue, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(ExportQueue::default());
        }
        Err(error) => {
            return Err(format!(
                "failed to read export queue snapshot from '{}': {error}",
                path.display()
            ));
        }
    };
    let mut queue = queue_from_json(&text)
        .map_err(|error| format!("invalid export queue snapshot in '{}': {error}", path.display()))?;
    sanitize_loaded_queue(&mut queue);
    Ok(queue)
}

/// Run the next queued job on a background thread.
///
/// The claim happens synchronously on the calling thread: the first
/// [`JobState::Queued`] job is marked `Running{progress01: 0.0}` before
/// this returns, so callers can render the `Running` state without
/// racing the new thread. Claims are single-flight: while a job is
/// `Running` (including one claimed by an earlier call whose thread is
/// still executing), a further call returns `None` without claiming or
/// changing any state -- see `claim_next_single_flight` (which layers
/// the refusal over the output-collision-aware `claim_next_queued`
/// picker). The spawned thread then calls
/// `runner(settings)` (with the lock released) and writes the result back
/// under the lock: `Ok(path)` -> [`JobState::Done`], `Err(error)` ->
/// [`JobState::Failed`], discarded entirely if the job was cancelled (or
/// cancelled and cleared) while running.
///
/// The returned handle joins the thread and yields the claimed job's id.
///
/// Returns `None` -- dropping `runner` uncalled -- when no job is queued,
/// when a job is already [`JobState::Running`] (single-flight refusal:
/// nothing is claimed and no state changes), or when the OS refuses to
/// spawn the thread (in which case the claimed job is restored to
/// `Queued` for a later retry).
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
        queue.claim_next_single_flight()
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
///
/// Container (T1059/T1129): `settings.format` in the ctx is now
/// `settings.format.as_str()` (`"mp4"` -- byte-identical to the former
/// hardcoded value for MP4 settings -- or `"mkv"` for
/// [`ExportFormat::Mkv`]) instead of ignoring `settings.format`.
/// Downstream verdict (editor-core `export_args.rs`, read-only here,
/// T1129): `build_args` ACCEPTS `"mkv"` whole-file -- it emits
/// `-f matroska` explicitly (no `-movflags +faststart` / MP4-only tail,
/// no `-tag:v hvc1`), so a queued MKV job encodes via
/// [`build_editor_core_ffmpeg_args`]. Segment mode still REJECTS mkv
/// (`unsupported container 'mkv' yet: ... segment mode supports only
/// mp4 (and mov) finals; mkv is whole-file only`), and a caption
/// sidecar with mkv is likewise rejected (`unsupported
/// captionSidecarPath for mkv yet`) rather than muxed silently. This
/// ctx helper always builds whole-file ctxs (no `segment` /
/// `captionSidecarPath` keys), so those two rejections are pinned by
/// direct-ctx asserts in the test below.
///
/// This is the no-effects form: it delegates to
/// [`editor_core_ctx_for_settings_with_effects`] with an empty slice, so
/// its ctx carries no `videoFilter` key (exactly as before T846).
pub fn editor_core_ctx_for_settings(
    settings: &ExportSettings,
    wav_path: Option<&Path>,
    total_frames: u64,
) -> serde_json::Value {
    editor_core_ctx_for_settings_with_effects(settings, wav_path, total_frames, &[])
}

/// Effects-aware variant of [`editor_core_ctx_for_settings`]: identical
/// ctx, plus a single `videoFilter` key when
/// [`crate::effects::ffmpeg_filter_chain`] returns `Some(chain)` for
/// `effects` (the chain as one string value; editor-core validates it
/// and appends it after its pinned `scale=` segment inside the single
/// `-vf` argv element -- T763). Empty/disabled/neutral `effects` yield
/// `None` there, so the key is absent and the ctx is exactly the
/// [`editor_core_ctx_for_settings`] output.
pub fn editor_core_ctx_for_settings_with_effects(
    settings: &ExportSettings,
    wav_path: Option<&Path>,
    total_frames: u64,
    effects: &[crate::effects::EffectState],
) -> serde_json::Value {
    let mut ctx = serde_json::json!({
        "settings": {
            "codec": "h264",
            "format": settings.format.as_str(),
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
    });
    if let Some(chain) = crate::effects::ffmpeg_filter_chain(effects) {
        if let Some(object) = ctx.as_object_mut() {
            object.insert("videoFilter".to_string(), serde_json::Value::String(chain));
        }
    }
    ctx
}

/// Return a copy of ctx with caption burn-in enabled (T1314): the
/// owned `ctx` with `"captionBurnIn": true` and `"captionSidecarPath":
/// <sidecar_path.display() string>` inserted (overwriting any existing
/// values for those two keys; every other key -- e.g. a `videoFilter`
/// from [`editor_core_ctx_for_settings_with_effects`] -- is preserved
/// verbatim). The caller's original ctx is untouched when they pass a
/// clone, as `ctx` is taken by value and only that owned copy is
/// mutated.
///
/// This is the only way queued exports should gain the burn-in keys:
/// editor-core (T1264) accepts them as strict keys -- `ctx.captionBurnIn`
/// must be a boolean when present, and `true` requires a present,
/// non-blank `ctx.captionSidecarPath` -- and then burns the sidecar in
/// via `,subtitles='<path>'` appended last to the single `-vf` instead
/// of muxing it (whole-file MP4 only; segment mode and mkv are rejected
/// downstream by `editor_core::export_args::build_args` with named
/// errors, so no check for those lives here).
///
/// Validation mirrors the burn-in path rejection set exactly, so a
/// path rejected here is the same set editor-core's
/// `subtitles_filter_arg` and the native
/// [`crate::export::escape_subtitles_filter_path`] reject -- a `Err`
/// naming `ctx.captionSidecarPath`, never a mangled filtergraph at
/// spawn time:
///
/// - an empty or blank (whitespace-only) path -- editor-core parses a
///   blank sidecar as absent, so burn-in without a usable sidecar is
///   rejected up front instead of producing the downstream
///   `captionBurnIn requires captionSidecarPath` error;
/// - a non-UTF-8 path (the argv is `Vec<String>`, so it cannot be
///   represented losslessly);
/// - a path containing `'`, a control character, or `://` (an
///   apostrophe cannot be represented safely inside the quoted
///   `subtitles='...'` argument, and `://` would let the filter open a
///   remote protocol instead of the local sidecar file).
///
/// A non-object `ctx` is likewise an `Err` (there are no keys to insert
/// into). Use [`without_caption_burn_in`] to toggle back off.
///
/// Integrator note (dialog/app.rs follow-up, not this file): gate
/// enabling this on the export dialog toggle AND an
/// `ffmpeg -filters` probe -- run `<program> -hide_banner -filters`,
/// parse the listing with `editor_core::ffmpeg::parse_filter_names`
/// and require `editor_core::ffmpeg::has_filter(names, "subtitles")`
/// (or the [`crate::export::ffmpeg_has_subtitles_filter`] wrapper)
/// before calling this; when the filter is unavailable, leave burn-in
/// off via [`without_caption_burn_in`].
pub fn with_caption_burn_in(
    ctx: serde_json::Value,
    sidecar_path: &Path,
) -> Result<serde_json::Value, String> {
    let mut ctx = ctx;
    if !ctx.is_object() {
        return Err(
            "ctx must be a JSON object to add caption burn-in keys \
             (ctx.captionBurnIn / ctx.captionSidecarPath)"
                .to_string(),
        );
    }
    let sidecar = sidecar_path.display().to_string();
    if sidecar.trim().is_empty() {
        return Err(
            "ctx.captionBurnIn requires ctx.captionSidecarPath (a non-blank \
             sidecar path string): set captionBurnIn=false or pass the sidecar \
             to burn in"
                .to_string(),
        );
    }
    if sidecar_path.to_str().is_none() {
        return Err(format!(
            "ctx.captionSidecarPath {sidecar:?} cannot be used for caption burn-in: \
             path must be valid UTF-8 to be represented in the subtitles filter argument"
        ));
    }
    if sidecar.contains('\'')
        || sidecar.contains("://")
        || sidecar.chars().any(|c| c.is_control())
    {
        return Err(format!(
            "ctx.captionSidecarPath {sidecar:?} cannot be used for caption burn-in: \
             paths containing a single quote, a control character or '://' cannot \
             be represented safely in the subtitles filter argument"
        ));
    }
    let object = ctx
        .as_object_mut()
        .expect("ctx checked to be an object above");
    object.insert("captionBurnIn".to_string(), serde_json::Value::Bool(true));
    object.insert(
        "captionSidecarPath".to_string(),
        serde_json::Value::String(sidecar),
    );
    Ok(ctx)
}

/// Return ctx with caption burn-in removed (T1314): the owned `ctx`
/// with both `"captionBurnIn"` and `"captionSidecarPath"` removed when
/// present, every other key preserved verbatim -- for settings
/// toggling, so switching burn-in off restores exactly the ctx built
/// by [`editor_core_ctx_for_settings_with_effects`]. A ctx with neither
/// key is returned unchanged, and a non-object ctx passes through
/// unchanged (there are no keys to remove). Removing the sidecar key
/// too means toggling off never silently falls back to muxing the
/// sidecar as a `mov_text` track; callers that want muxing set
/// `captionSidecarPath` alone.
pub fn without_caption_burn_in(ctx: serde_json::Value) -> serde_json::Value {
    let mut ctx = ctx;
    if let Some(object) = ctx.as_object_mut() {
        object.remove("captionBurnIn");
        object.remove("captionSidecarPath");
    }
    ctx
}

/// Return a copy of ctx with measured (two-pass) loudnorm enabled
/// (T1481, reconciled with editor-core T1452): the owned `ctx` with
/// `"loudnormMeasured": {inputI, inputTp, inputLra, inputThresh,
/// targetOffset}` inserted and any `"loudnorm"` key removed (see the
/// mutual-exclusion note below); every other key -- e.g. a
/// `videoFilter` from [`editor_core_ctx_for_settings_with_effects`]
/// or the caption keys from [`with_caption_burn_in`] -- is preserved
/// verbatim. The caller's original ctx is untouched when they pass a
/// clone, as `ctx` is taken by value and only that owned copy is
/// mutated.
///
/// Field mapping is field-for-field from
/// `editor_core::audio_probe::LoudnormStats` (`audio_probe.rs`:
/// `input_i`, `input_tp`, `input_lra`, `input_thresh`,
/// `target_offset`, all `f64`) to the camelCase JSON keys
/// editor-core's `export_args::parse_loudnorm_measured` reads:
/// `input_i -> inputI`, `input_tp -> inputTp`,
/// `input_lra -> inputLra`, `input_thresh -> inputThresh`,
/// `target_offset -> targetOffset`. Each value is inserted as a JSON
/// number (never a string), exactly as measured.
///
/// Mutual exclusion (T1452 decision, editor-core `export_args.rs`):
/// `loudnormMeasured` and `loudnorm=true` are mutually exclusive --
/// supplying both is a downstream `Err` naming both keys, because
/// the bool selects the single-pass chain while the object selects
/// the measured chain. Measured mode is therefore requested by the
/// measured object ALONE (no `loudnorm` bool key), and this helper
/// enforces that at ctx-build time by removing any pre-existing
/// `"loudnorm"` key (whatever its value) before inserting
/// `"loudnormMeasured"`, so a ctx built here can never trip the
/// downstream mutual-exclusion rejection. Use
/// [`without_loudnorm_measured`] to toggle measured mode back off;
/// removing it does not restore a removed `"loudnorm"` key (that
/// key alone is only loudnormMeasured's counterpart removal, not a
/// stored predecessor -- re-enable single-pass loudnorm explicitly,
/// e.g. via [`editor_core_ctx_for_job`] with `loudnorm = true`).
///
/// A non-object `ctx` is an `Err` (there are no keys to insert
/// into). A non-finite measured field (`NaN` / `±∞` in any of the
/// five stats) is likewise an `Err` naming that field
/// (`ctx.loudnormMeasured.<key>` and its `LoudnormStats` source
/// field) -- `serde_json` numbers cannot represent non-finite
/// values, and editor-core rejects them downstream, so they are
/// refused up front instead of silently becoming `null`. No other
/// range policy lives here (e.g. editor-core's `inputLra >= 0`
/// bound): that verdict stays downstream in
/// `editor_core::export_args::build_args`, which also enforces the
/// measured chain's whole-file-only and `audioWavPath` requirements.
pub fn with_loudnorm_measured(
    ctx: serde_json::Value,
    measured: &editor_core::audio_probe::LoudnormStats,
) -> Result<serde_json::Value, String> {
    let mut ctx = ctx;
    if !ctx.is_object() {
        return Err(
            "ctx must be a JSON object to add measured loudnorm key \
             (ctx.loudnormMeasured)"
                .to_string(),
        );
    }
    // Validate every stat before mutating, so a rejection never
    // leaves a half-inserted object behind.
    for (json_key, rust_field, value) in [
        ("inputI", "input_i", measured.input_i),
        ("inputTp", "input_tp", measured.input_tp),
        ("inputLra", "input_lra", measured.input_lra),
        ("inputThresh", "input_thresh", measured.input_thresh),
        ("targetOffset", "target_offset", measured.target_offset),
    ] {
        if !value.is_finite() {
            return Err(format!(
                "ctx.loudnormMeasured.{json_key} must be a finite number \
                 (LoudnormStats.{rust_field}), got {value}"
            ));
        }
    }
    let number = |value: f64| {
        serde_json::Value::Number(
            serde_json::Number::from_f64(value)
                .expect("measured loudnorm value checked finite above"),
        )
    };
    let mut measured_object = serde_json::Map::new();
    measured_object.insert("inputI".to_string(), number(measured.input_i));
    measured_object.insert("inputTp".to_string(), number(measured.input_tp));
    measured_object.insert("inputLra".to_string(), number(measured.input_lra));
    measured_object.insert(
        "inputThresh".to_string(),
        number(measured.input_thresh),
    );
    measured_object.insert(
        "targetOffset".to_string(),
        number(measured.target_offset),
    );
    let object = ctx
        .as_object_mut()
        .expect("ctx checked to be an object above");
    // Mutual exclusion (T1452): measured alone, no `loudnorm` bool key.
    object.remove("loudnorm");
    object.insert(
        "loudnormMeasured".to_string(),
        serde_json::Value::Object(measured_object),
    );
    Ok(ctx)
}

/// Return ctx with measured loudnorm removed (T1481): the owned `ctx`
/// with only the `"loudnormMeasured"` key removed when present,
/// every other key preserved verbatim -- for settings toggling, so
/// switching measured loudnorm off restores exactly the ctx built
/// by [`editor_core_ctx_for_settings_with_effects`] (when that base
/// carried no `"loudnorm"` key either; see [`with_loudnorm_measured`]
/// on why a removed `"loudnorm"` key is not restored here). A ctx
/// with no `"loudnormMeasured"` key is returned unchanged, and a
/// non-object ctx passes through unchanged (there are no keys to
/// remove). Only `"loudnormMeasured"` is removed: a `"loudnorm"`
/// key present on the input is left exactly as it was.
pub fn without_loudnorm_measured(ctx: serde_json::Value) -> serde_json::Value {
    let mut ctx = ctx;
    if let Some(object) = ctx.as_object_mut() {
        object.remove("loudnormMeasured");
    }
    ctx
}

/// Compose the editor-core ctx for one queued job from its runner
/// prefs (T1393): the no-effects base ctx plus the dialog's caption
/// burn-in and loudnorm toggles, in that order.
///
/// Base: [`editor_core_ctx_for_settings`] -- the no-effects entry,
/// which itself delegates to
/// [`editor_core_ctx_for_settings_with_effects`] with an empty slice
/// -- called with `wav_path = None` and `total_frames = 0`, because
/// this prefs-only signature carries neither (an integrator holding
/// a mixdown WAV / frame count sets `audioWavPath` / `totalFrames`
/// on the returned ctx, or builds via the effects-aware entry
/// directly). The ctx therefore never carries a `videoFilter` key.
///
/// Prefs, applied on top of the base:
///
/// - `loudnorm` (T1374): when `true`, insert exactly
///   `"loudnorm": true` -- the strict-bool key editor-core's builder
///   reads. When `false`, insert nothing (the key stays absent, not
///   `false`), matching editor-core's absent/null/`false` = off rule.
/// - `burn_in_ass`: when `Some(path)`, delegate to
///   [`with_caption_burn_in`] and propagate its `Err` verbatim (a
///   blank, non-UTF-8, or unrepresentable sidecar path is rejected
///   there, naming `ctx.captionSidecarPath`); when `None`, neither
///   caption key is touched.
///
/// `burn_in_ass = None` with `loudnorm = false` returns the base ctx
/// unchanged (byte-identical `Value`); each toggle alone adds only
/// its own key(s) and leaves every base key untouched. No
/// container/segment validation lives here: mkv + loudnorm builds a
/// ctx (editor-core accepts loudnorm whole-file for mkv), and the
/// segment-mode loudnorm rejection -- like loudnorm's requirement of
/// a present `audioWavPath`, which a `None`-WAV base cannot supply --
/// is a builder-side verdict in
/// `editor_core::export_args::build_args`, not a ctx-level one.
pub fn editor_core_ctx_for_job(
    settings: &ExportSettings,
    burn_in_ass: Option<&Path>,
    loudnorm: bool,
) -> Result<serde_json::Value, String> {
    let mut ctx = editor_core_ctx_for_settings(settings, None, 0);
    if loudnorm {
        if let Some(object) = ctx.as_object_mut() {
            object.insert("loudnorm".to_string(), serde_json::Value::Bool(true));
        }
    }
    if let Some(sidecar_path) = burn_in_ass {
        ctx = with_caption_burn_in(ctx, sidecar_path)?;
    }
    Ok(ctx)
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
    build_editor_core_ffmpeg_args_with_effects(settings, wav_path, total_frames, &[])
}

/// Effects-aware variant of [`build_editor_core_ffmpeg_args`]: the ctx
/// comes from [`editor_core_ctx_for_settings_with_effects`], so a
/// non-empty effects chain reaches the spawned argv as
/// `-vf scale=out_color_matrix=bt709:out_range=tv,<chain>` (one `-vf`
/// element, via editor-core's T763 `videoFilter` handling). Empty/
/// disabled/neutral `effects` spawn exactly the
/// [`build_editor_core_ffmpeg_args`] argv.
pub fn build_editor_core_ffmpeg_args_with_effects(
    settings: &ExportSettings,
    wav_path: Option<&Path>,
    total_frames: u64,
    effects: &[crate::effects::EffectState],
) -> Result<Vec<OsString>, String> {
    let ctx = editor_core_ctx_for_settings_with_effects(settings, wav_path, total_frames, effects);
    build_editor_core_ffmpeg_args_for_ctx(&ctx)
}

/// Build the ffmpeg argv from an already-composed editor-core ctx (the
/// thin conversion the runner's prefs-aware path uses): editor-core's
/// `build_args` rejection is wrapped with the same
/// `editor-core export_args rejected export settings: ` prefix every
/// other builder here uses, so a ctx-level rejection (e.g. loudnorm
/// without a WAV -- `ctx.loudnorm requires ctx.audioWavPath ...`)
/// surfaces through the identical error path as a settings rejection.
pub fn build_editor_core_ffmpeg_args_for_ctx(
    ctx: &serde_json::Value,
) -> Result<Vec<OsString>, String> {
    editor_core::export_args::build_args(ctx)
        .map(|args| args.into_iter().map(OsString::from).collect())
        .map_err(|error| format!("editor-core export_args rejected export settings: {error}"))
}

/// How one export's loudnorm toggle resolves for this run (T1470,
/// LOUDNORM-RUNNER-SPEC Phase 1 §6/§8.1): the pure decision
/// [`loudnorm_plan`] makes from (source WAV, toggle, ffmpeg presence)
/// before any subprocess runs.
///
/// - `Off`: toggle off -- encode exactly as before, no loudnorm key,
///   no warning.
/// - `TwoPass { source_wav }`: toggle on, a source WAV exists, and
///   ffmpeg exists as configured -- measure + apply run on
///   `source_wav` into a scratch `loudnorm.wav`, which then feeds the
///   encode with the ctx loudnorm key **off** (the normalization is
///   already baked into the PCM). A measure/apply failure inside
///   `execute` downgrades this plan to the single-pass fallback.
/// - `SinglePassFallback { reason }`: toggle on but measured
///   two-pass is impossible before the encode even starts. When a
///   WAV exists (`reason` names the missing ffmpeg) the encode keeps
///   single-pass loudnorm (`"loudnorm": true` over the original WAV);
///   when no WAV exists (`reason` names the missing WAV) there is
///   nothing to single-pass either -- editor-core would reject the
///   loudnorm key without `audioWavPath` -- so the encode proceeds
///   video-only per the §8.1 no-audio row and `execute` records the
///   spec's ignored-normalize warning instead of the fallback one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoudnormPlan {
    /// Loudnorm toggle off (see [`loudnorm_plan`]).
    Off,
    /// Measured two-pass over this source WAV (see [`loudnorm_plan`]).
    TwoPass {
        /// The mixdown WAV to measure and re-render normalized.
        source_wav: PathBuf,
    },
    /// Degraded single-pass (or, without a WAV, video-only) encode;
    /// `reason` names why measured two-pass is impossible.
    SinglePassFallback {
        /// Short cause phrase: missing WAV, or ffmpeg not found.
        reason: String,
    },
}

/// Resolve the loudnorm plan for one run (T1470): pure, no I/O -- the
/// caller supplies `ffmpeg_exists` (for the runner, whether
/// `Path::new(&config.ffmpeg_program).exists()`; a bare program name
/// resolved only via `PATH` therefore reads as missing here, which
/// degrades to single-pass -- the encode spawn still resolves it --
/// rather than failing the measure pass blind, per the spec §6.3
/// bare-name caveat).
///
/// Matrix (spec §8.1): `loudnorm == false` -> [`LoudnormPlan::Off`]
/// regardless of WAV/ffmpeg; loudnorm on with no WAV ->
/// `SinglePassFallback` naming the missing WAV (checked before the
/// ffmpeg test, so a WAV-less run reports the WAV, not ffmpeg);
/// loudnorm on with a WAV but no ffmpeg -> `SinglePassFallback`
/// naming ffmpeg; otherwise -> [`LoudnormPlan::TwoPass`].
pub fn loudnorm_plan(
    wav: Option<&Path>,
    loudnorm: bool,
    ffmpeg_exists: bool,
) -> LoudnormPlan {
    if !loudnorm {
        return LoudnormPlan::Off;
    }
    let Some(wav) = wav else {
        return LoudnormPlan::SinglePassFallback {
            reason: "missing audio WAV: no mixdown WAV path configured".to_string(),
        };
    };
    if !ffmpeg_exists {
        return LoudnormPlan::SinglePassFallback {
            reason: "ffmpeg not found".to_string(),
        };
    }
    LoudnormPlan::TwoPass {
        source_wav: wav.to_path_buf(),
    }
}

/// Spec §8.1 no-audio warning, verbatim: loudnorm on, no WAV -- the
/// export proceeds video-only (no `-af`, no ctx loudnorm key; the
/// builder would reject the key without a WAV).
const LOUDNORM_NO_AUDIO_WARNING: &str =
    "loudness normalize ignored: no audio track in this export";

/// Spec §8.2 fallback warning template, stage-named, for every
/// WAV-present degradation (missing ffmpeg, measure `Err`, apply
/// `Err`): the encode still applies single-pass loudnorm over the
/// original WAV.
fn loudnorm_fallback_warning(reason: &str) -> String {
    format!(
        "stage 'loudness': measured loudnorm failed ({reason}); falling back to single-pass loudnorm"
    )
}

/// Scratch normalized-WAV path for one loudnorm pre-pass (T1470,
/// spec §6.2): under the OS temp dir, named
/// `openreel-loudnorm-{pid}-{counter}.wav`. The spec's
/// `{job_id}-{pid}` shape is adapted to `{pid}-{counter}` because
/// `execute`/`run` carry no [`ExportJobId`] (their signatures are
/// the dialog-facing surface; widening them is outside this change)
/// -- the process-wide counter keeps concurrent direct `run` calls
/// distinct exactly as a job id would, and queued runs are
/// single-flight anyway. No runner temp-dir handling existed to
/// reuse. The caller-supplied mixdown WAV is never written to.
fn loudnorm_temp_wav_path() -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let count = COUNTER.fetch_add(1, Ordering::SeqCst);
    std::env::temp_dir().join(format!(
        "openreel-loudnorm-{}-{}.wav",
        std::process::id(),
        count
    ))
}

/// RAII guard for the scratch `loudnorm.wav` (T1470, spec §6.2):
/// dropping it removes the file (best-effort), so the partial or
/// finished normalized WAV dies on **every** exit path out of
/// `execute` after creation -- success, encode failure, cancel
/// between passes, and unwind alike. Held in `execute` from
/// creation until the function returns, which is what makes manual
/// cleanup at each return point unnecessary.
struct LoudnormTempWav {
    path: PathBuf,
}

impl LoudnormTempWav {
    fn new(path: PathBuf) -> Self {
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for LoudnormTempWav {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Loudnorm pre-pass budget (T1632, RUNNER-TIMEOUT-POLICY §5): both
/// passes are class B at `30 s + 6 s per media-minute`, capped at
/// `1800 s`; the duration is [`ExportRunnerConfig::duration_sec`]
/// when `> 0`, otherwise unknown -> cap (§3.2). A present
/// `override_` (production: `OPENREEL_RUNNER_TIMEOUT_SECS` via
/// `editor_core::ffmpeg::runner_timeout_override`, §3.4) replaces
/// the computed budget outright.
fn loudnorm_prepass_timeout(duration_sec: f64, override_: Option<Duration>) -> Duration {
    let duration_opt = (duration_sec > 0.0).then_some(duration_sec);
    editor_core::ffmpeg::effective_timeout(
        editor_core::ffmpeg::scaled_timeout(
            editor_core::ffmpeg::LOUDNORM_BASE_TIMEOUT,
            editor_core::ffmpeg::LOUDNORM_PER_MEDIA_MINUTE,
            duration_opt,
            editor_core::ffmpeg::LOUDNORM_TIMEOUT_CAP,
        ),
        override_,
    )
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

/// Frame-provider trait object the plain runner path erases its
/// provider to internally: the raw RGBA frame for a frame index.
type FrameProviderFn<'a> = dyn FnMut(u64) -> Result<Vec<u8>, String> + Send + 'a;

/// Real ffmpeg export runner: spawn one serial ffmpeg process for an
/// [`ExportSettings`] job, feed it frames, stream progress, and support
/// cancellation by killing the child.
///
/// The argv comes from editor-core's `build_args` over this runner's
/// ctx ([`ExportRunner::runner_ctx_for`]; always the rawvideo `pipe:0`
/// shape -- with effects off, loudnorm off and no burn-in it is
/// exactly the [`build_editor_core_ffmpeg_args`] argv), so a run
/// *requires* a
/// frame provider;
/// without one [`ExportRunner::run`]'s internal path fails pre-spawn
/// with [`FRAME_PROVIDER_NOT_WIRED_ERROR`]. Cloneable wrapper around the
/// config plus the shared cancel flag: keep an `Arc<ExportRunner>` from
/// [`run_next_in_background_with_runner`] (or the dialog helper) to call
/// [`ExportRunner::cancel`] from the UI thread -- the poll loop sees it
/// within 50 ms, kills ffmpeg, reaps it, and the job lands `Cancelled`.
///
/// Effects live on the runner itself (see [`ExportRunner::set_effects`]),
/// not on [`ExportRunnerConfig`]: config struct literals exist outside
/// this module (`export_dialog.rs`'s confirm path and the tests here),
/// so adding a field there would break them. The runner's fields are
/// private and it is built via [`ExportRunner::new`], so an interior
/// effects field (default empty) breaks no literal anywhere.
///
/// Loudnorm follows the same precedent (T1455, LOUDNORM-RUNNER-SPEC
/// §1/§5): a private `loudnorm` field (default `false`), set via
/// [`ExportRunner::set_loudnorm`] / [`ExportRunner::with_loudnorm`]
/// beside the effects accessors, and threaded into the editor-core ctx
/// in [`ExportRunner::execute`] (see [`ExportRunner::runner_ctx_for`]).
/// It is deliberately not a `pub` field and not on
/// [`ExportRunnerConfig`]: no struct-literal construction of
/// `ExportRunner` exists outside this module's `new` (the dialog builds
/// via `ExportRunner::new(ExportRunnerConfig { ... })`), so a private
/// field breaks no literal anywhere, and mirroring `effects` keeps one
/// runner-prefs convention. The dialog toggle itself is wired in by
/// the dialog/app follow-up (out of this file); until then a default
/// runner's ctx/argv are unchanged. The T2723 loudness target
/// ([`ExportRunner::set_loudness_target`]) follows the same
/// private-field precedent beside it: `None` defaults keep the
/// legacy `-16` / `-1.5` apply argv byte-identically.
///
/// Phase 1 wiring (T1470, LOUDNORM-RUNNER-SPEC §6/§8): `execute`
/// resolves [`loudnorm_plan`] before building its ctx -- measured
/// two-pass (measure + apply into a scratch `loudnorm.wav`, ctx
/// loudnorm off) when a WAV and ffmpeg exist, single-pass fallback
/// (ctx loudnorm on, original WAV) on measure/apply failure, and
/// video-only with the no-audio warning when no WAV exists.
/// Degradations are recorded in the runner's warning slot (beside
/// `cancel`, spec §8.2); `run_next_in_background_with_runner` copies
/// it onto the job via [`ExportQueue::set_warning`] before the
/// terminal write-back, and direct `run` callers read it via
/// [`ExportRunner::take_warning`].
///
/// Caption burn-in follows the same precedent (T1518, mirroring
/// T1455's loudnorm threading): a private `burn_in_ass` field
/// (default `None`), set via [`ExportRunner::set_burn_in_ass`] /
/// [`ExportRunner::with_burn_in_ass`] beside the effects/loudnorm
/// accessors, and threaded into the editor-core ctx in
/// `runner_ctx_with` via
/// `editor_core_ctx_for_job(settings, self.burn_in_ass.as_deref(), loudnorm)`
/// (T1393 [`with_caption_burn_in`] then inserts
/// `"captionBurnIn": true` + `"captionSidecarPath"`). It is likewise
/// neither a `pub` field nor on [`ExportRunnerConfig`], so no
/// struct-literal construction anywhere breaks. The loudnorm
/// pre-pass in `execute` only resolves the (`wav_path`, loudnorm)
/// pair it hands to `runner_ctx_with`; `runner_ctx_with` reads the
/// burn-in field independently of that pair and its overlay only
/// inserts `audioWavPath` / `totalFrames` / `videoFilter`, so no
/// loudnorm outcome (two-pass baked-in, single-pass fallback, or
/// no-audio) can clobber the caption keys.
#[derive(Debug, Clone)]
pub struct ExportRunner {
    config: ExportRunnerConfig,
    cancel: Arc<AtomicBool>,
    effects: Vec<crate::effects::EffectState>,
    loudnorm: bool,
    loudness_target_lufs: Option<f64>,
    loudness_true_peak: Option<f64>,
    burn_in_ass: Option<PathBuf>,
    warning: Arc<Mutex<Option<String>>>,
}

impl ExportRunner {
    /// A runner with `config`, a cleared cancel flag, no effects,
    /// loudnorm off and no caption burn-in (the spawned argv is then
    /// exactly the pre-T846 one).
    pub fn new(config: ExportRunnerConfig) -> Self {
        Self {
            config,
            cancel: Arc::new(AtomicBool::new(false)),
            effects: Vec::new(),
            loudnorm: false,
            loudness_target_lufs: None,
            loudness_true_peak: None,
            burn_in_ass: None,
            warning: Arc::new(Mutex::new(None)),
        }
    }

    /// The configuration this runner was built with.
    pub fn config(&self) -> &ExportRunnerConfig {
        &self.config
    }

    /// Set the effects this runner applies to every export it runs: the
    /// slice is threaded into the editor-core ctx as `videoFilter`
    /// (see [`editor_core_ctx_for_settings_with_effects`]) when the
    /// encode argv is built in the runner's execute path. Call before
    /// wrapping the runner in an `Arc` / handing it to
    /// [`run_next_in_background_with_runner`] (or use the
    /// [`ExportRunner::with_effects`] builder); an empty, disabled or
    /// neutral slice leaves the argv unchanged.
    pub fn set_effects(&mut self, effects: Vec<crate::effects::EffectState>) {
        self.effects = effects;
    }

    /// Builder form of [`ExportRunner::set_effects`], so the effects can
    /// be supplied inline while constructing the (soon to be shared)
    /// runner: `Arc::new(ExportRunner::new(config).with_effects(effects))`.
    pub fn with_effects(mut self, effects: Vec<crate::effects::EffectState>) -> Self {
        self.set_effects(effects);
        self
    }

    /// The effects configured via [`ExportRunner::set_effects`] /
    /// [`ExportRunner::with_effects`] (empty by default).
    pub fn effects(&self) -> &[crate::effects::EffectState] {
        &self.effects
    }

    /// Set whether every export this runner runs applies single-pass
    /// loudnorm (T1455): the flag is threaded into the editor-core ctx
    /// as `"loudnorm": true` (see [`ExportRunner::runner_ctx_for`])
    /// when the encode argv is built in the runner's execute path, so
    /// editor-core emits its `-af loudnorm=...` pair. Call before
    /// wrapping the runner in an `Arc` / handing it to
    /// [`run_next_in_background_with_runner`] (or use the
    /// [`ExportRunner::with_loudnorm`] builder), beside
    /// [`ExportRunner::set_effects`]. `false` (the default) inserts no
    /// key and leaves the argv unchanged. In `execute` the toggle is
    /// planned by [`loudnorm_plan`] (T1470): with a WAV it runs the
    /// measured two-pass when possible and single-pass fallback
    /// otherwise (recorded as a job warning); without a WAV the
    /// export proceeds video-only with the no-audio warning (spec
    /// §8.1) instead of the raw ctx rejection
    /// [`ExportRunner::runner_ctx_for`] alone would surface at
    /// `build_args`.
    pub fn set_loudnorm(&mut self, loudnorm: bool) {
        self.loudnorm = loudnorm;
    }

    /// Builder form of [`ExportRunner::set_loudnorm`], so the toggle
    /// can be supplied inline while constructing the (soon to be
    /// shared) runner, beside [`ExportRunner::with_effects`]:
    /// `Arc::new(ExportRunner::new(config).with_loudnorm(true))`.
    pub fn with_loudnorm(mut self, loudnorm: bool) -> Self {
        self.set_loudnorm(loudnorm);
        self
    }

    /// Whether loudnorm was configured via [`ExportRunner::set_loudnorm`]
    /// / [`ExportRunner::with_loudnorm`] (`false` by default).
    pub fn loudnorm(&self) -> bool {
        self.loudnorm
    }

    /// Set the loudness target every two-pass loudnorm run on this
    /// runner applies (T2723, beside [`ExportRunner::set_loudnorm`]):
    /// `loudness_target_lufs` in LUFS and `loudness_true_peak` in
    /// dBTP, threaded into the targeted editor-core apply runners
    /// (`apply_loudnorm_to_wav_with_target_and_timeout_and_cancel` on
    /// the legacy pipe path in `execute`, and stage `'loudness'`
    /// via `run_loudnorm_two_pass_stage_observed_with_target` on the
    /// native path -- where a [`NativeExportPlan`] target, when the
    /// plan carries one, takes precedence over this runner's). Each
    /// leg is stored verbatim; `None` (the default) resolves to the
    /// legacy editor-core default at the apply call site (`-16`
    /// LUFS / `-1.5` dBTP), never a derived `0.0`. Editor-core
    /// sanitizes at apply time (`-40..=-5` LUFS / `-3..=0` dBTP,
    /// non-finite to the defaults) as the backstop, so garbage here
    /// cannot reach the filter string. Call before wrapping the
    /// runner in an `Arc` (or use [`ExportRunner::with_loudness_target`]).
    /// Private fields, not [`ExportRunnerConfig`]: config literals
    /// exist outside this module (the T1455 precedent above).
    pub fn set_loudness_target(
        &mut self,
        loudness_target_lufs: Option<f64>,
        loudness_true_peak: Option<f64>,
    ) {
        self.loudness_target_lufs = loudness_target_lufs;
        self.loudness_true_peak = loudness_true_peak;
    }

    /// Builder form of [`ExportRunner::set_loudness_target`], beside
    /// [`ExportRunner::with_loudnorm`]:
    /// `Arc::new(ExportRunner::new(config).with_loudness_target(Some(-14.0), Some(-1.0)))`.
    pub fn with_loudness_target(
        mut self,
        loudness_target_lufs: Option<f64>,
        loudness_true_peak: Option<f64>,
    ) -> Self {
        self.set_loudness_target(loudness_target_lufs, loudness_true_peak);
        self
    }

    /// The loudness target configured via
    /// [`ExportRunner::set_loudness_target`] /
    /// [`ExportRunner::with_loudness_target`] (`None` by default:
    /// the legacy `-16` LUFS at the apply call site).
    pub fn loudness_target_lufs(&self) -> Option<f64> {
        self.loudness_target_lufs
    }

    /// The true-peak ceiling configured beside
    /// [`ExportRunner::loudness_target_lufs`] (`None` by default:
    /// the legacy `-1.5` dBTP at the apply call site).
    pub fn loudness_true_peak(&self) -> Option<f64> {
        self.loudness_true_peak
    }

    /// Set the caption ASS sidecar this runner burns into every
    /// export it runs (T1518, loudnorm/effects precedent): `Some(path)`
    /// is threaded into the editor-core ctx as `"captionBurnIn": true`
    /// plus `"captionSidecarPath": <path>` by
    /// [`editor_core_ctx_for_job`] / [`with_caption_burn_in`] inside
    /// `runner_ctx_with` (see [`ExportRunner::runner_ctx_for`]), so
    /// editor-core burns the sidecar in via
    /// `,subtitles='<path>'` on the single `-vf` instead of muxing
    /// it. Call before wrapping the runner in an `Arc` / handing it
    /// to [`run_next_in_background_with_runner`] (or use the
    /// [`ExportRunner::with_burn_in_ass`] builder), beside
    /// [`ExportRunner::set_loudnorm`] / [`ExportRunner::set_effects`].
    /// `None` (the default) inserts no caption key and leaves the
    /// argv unchanged. An unrepresentable path (blank, non-UTF-8, a
    /// `'`, a control character or `://`) is not rejected here: the
    /// named `ctx.captionSidecarPath` `Err` propagates from
    /// `with_caption_burn_in` when the ctx is built. In `execute`
    /// the loudnorm pre-pass resolves only the wav/loudnorm pair;
    /// the burn-in keys are read from this field inside
    /// `runner_ctx_with`, which the loudnorm plan cannot clobber
    /// (see the `runner_ctx_with` overlay order).
    pub fn set_burn_in_ass(&mut self, burn_in_ass: Option<PathBuf>) {
        self.burn_in_ass = burn_in_ass;
    }

    /// Builder form of [`ExportRunner::set_burn_in_ass`], so the
    /// sidecar can be supplied inline while constructing the (soon
    /// to be shared) runner, beside [`ExportRunner::with_loudnorm`]
    /// / [`ExportRunner::with_effects`]:
    /// `Arc::new(ExportRunner::new(config).with_burn_in_ass(Some(path)))`.
    pub fn with_burn_in_ass(mut self, burn_in_ass: Option<PathBuf>) -> Self {
        self.set_burn_in_ass(burn_in_ass);
        self
    }

    /// The caption burn-in sidecar configured via
    /// [`ExportRunner::set_burn_in_ass`] /
    /// [`ExportRunner::with_burn_in_ass`] (`None` by default: no
    /// caption burn-in).
    pub fn burn_in_ass(&self) -> Option<&Path> {
        self.burn_in_ass.as_deref()
    }

    /// Take the non-fatal warning recorded by the most recent run on
    /// this runner (T1470, spec §8.2 slot): the loudnorm fallback
    /// notice when the last `execute` degraded, or `None` when it
    /// ran clean (the default, and after a take). Taking clears the
    /// slot, so a warning is reported exactly once;
    /// `run_next_in_background_with_runner` takes it into
    /// [`ExportQueue::set_warning`] after `run` returns, and each
    /// `execute` clears it on entry so a reused runner never leaks a
    /// stale notice into the next job. Direct `run` callers read it
    /// here instead.
    pub fn take_warning(&self) -> Option<String> {
        self.warning_slot_lock().take()
    }

    /// Lock the warning slot, recovering the inner value if a
    /// previous thread panicked while holding it (the `lock_queue`
    /// idiom).
    fn warning_slot_lock(&self) -> MutexGuard<'_, Option<String>> {
        self.warning
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Record (replace) the warning slot; `None` clears it.
    fn set_runner_warning(&self, warning: Option<String>) {
        *self.warning_slot_lock() = warning;
    }

    /// The editor-core ctx this runner builds for one export (T1455):
    /// the prefs layer from [`editor_core_ctx_for_job`] -- called as
    /// `editor_core_ctx_for_job(settings, self.burn_in_ass.as_deref(), self.loudnorm)`,
    /// so `loudnorm = false` inserts no key and `true` inserts exactly
    /// `"loudnorm": true`, and a `Some` burn-in sidecar inserts
    /// `"captionBurnIn": true` + `"captionSidecarPath"` (T1518,
    /// via T1393/T1314 [`with_caption_burn_in`]; `None` inserts
    /// neither caption key) -- overlaid with this runner's own
    /// execution inputs, which that prefs-only signature cannot carry
    /// (its doc anticipates the integrator setting them on the
    /// returned ctx): `audioWavPath` from `config.wav_path`,
    /// `totalFrames` from `config.total_frames`, and `videoFilter`
    /// when [`ExportRunner::effects`] yield a chain. With loudnorm
    /// off and no burn-in the result is therefore exactly the
    /// pre-T1455 [`editor_core_ctx_for_settings_with_effects`] ctx
    /// for the same inputs; with loudnorm on, only the `loudnorm`
    /// key differs; with burn-in on, only the two caption keys
    /// differ.
    ///
    /// The overlay inserts only `audioWavPath` / `totalFrames` /
    /// `videoFilter` -- it never removes the `loudnorm` or the
    /// caption keys -- so the loudnorm pre-pass outcomes in
    /// `execute` (which reach here only as the explicit
    /// wav/loudnorm pair of `runner_ctx_with`) cannot clobber
    /// burn-in: successful two-pass (scratch WAV, loudnorm off),
    /// single-pass fallback (original WAV, loudnorm on) and the
    /// no-audio fallback (no WAV, loudnorm off) all keep
    /// `"captionBurnIn"` / `"captionSidecarPath"` verbatim whenever
    /// [`ExportRunner::burn_in_ass`] is `Some`.
    ///
    /// No WAV validation lives here: `editor_core_ctx_for_job` itself
    /// never rejects loudnorm, and neither does this overlay -- a
    /// loudnorm runner without `config.wav_path` builds a ctx with
    /// `"loudnorm": true` and `audioWavPath: null`, and the rejection
    /// (`ctx.loudnorm requires ctx.audioWavPath ...`) surfaces when
    /// editor-core's `build_args` consumes the ctx
    /// ([`build_editor_core_ffmpeg_args_for_ctx`]), propagating out of
    /// `execute` through its existing `?` path into the job's `Failed`
    /// state exactly like any other argv-build rejection. `execute`
    /// itself never takes that rejection for loudnorm: it resolves
    /// [`loudnorm_plan`] first and builds via `runner_ctx_with` with
    /// a plan-resolved wav/loudnorm pair (see there).
    pub fn runner_ctx_for(
        &self,
        settings: &ExportSettings,
    ) -> Result<serde_json::Value, String> {
        self.runner_ctx_with(settings, self.config.wav_path.as_deref(), self.loudnorm)
    }

    /// [`ExportRunner::runner_ctx_for`] over an explicit wav/loudnorm
    /// pair (T1470): `execute`'s loudnorm pre-pass resolves the pair
    /// from [`loudnorm_plan`] -- scratch `loudnorm.wav` + loudnorm
    /// **off** after a successful two-pass, original WAV + loudnorm
    /// **on** for the single-pass fallback, no WAV + loudnorm off for
    /// the no-audio fallback -- and builds the encode ctx here, so
    /// the pairs handed to editor-core are always ones its builder
    /// accepts.
    ///
    /// Burn-in is read from `self.burn_in_ass` here (T1518), NOT
    /// from the wav/loudnorm pair, so every plan outcome above --
    /// two-pass baked-in (scratch WAV read as normal PCM), the
    /// single-pass fallback (`loudnorm` key on), and the no-audio
    /// fallback (no WAV, key off) -- preserves the caption keys
    /// exactly. Overlay order below inserts only `audioWavPath`,
    /// `totalFrames` and (when effects yield a chain)
    /// `videoFilter`: it removes nothing.
    fn runner_ctx_with(
        &self,
        settings: &ExportSettings,
        wav_path: Option<&Path>,
        loudnorm: bool,
    ) -> Result<serde_json::Value, String> {
        let mut ctx =
            editor_core_ctx_for_job(settings, self.burn_in_ass.as_deref(), loudnorm)?;
        if let Some(object) = ctx.as_object_mut() {
            object.insert(
                "audioWavPath".to_string(),
                wav_path
                    .map(|path| serde_json::Value::String(path.to_string_lossy().into_owned()))
                    .unwrap_or(serde_json::Value::Null),
            );
            object.insert(
                "totalFrames".to_string(),
                serde_json::json!(self.config.total_frames),
            );
        }
        if let Some(chain) = crate::effects::ffmpeg_filter_chain(&self.effects) {
            if let Some(object) = ctx.as_object_mut() {
                object.insert(
                    "videoFilter".to_string(),
                    serde_json::Value::String(chain),
                );
            }
        }
        Ok(ctx)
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
        let provider: &mut FrameProviderFn<'_> = &mut frame_provider;
        self.execute(settings, Some(provider), &mut on_progress)
    }

    /// Run one native-direct export synchronously (T1535,
    /// EXPORT-RUNNER-INTEGRATION-SPEC Phase 1 §3/§6/§7): step the
    /// `crate::export` stage runners for `plan` -- optional stage
    /// `'stabilize'` (only when some plan clip requests
    /// stabilization; its prepared specs feed `'video'`), stage
    /// `'mixdown'`
    /// (only for a non-empty `plan.audio_clips`), optional stage
    /// `'loudness'` (only when the runner's loudnorm toggle is on and
    /// a mixdown WAV was produced), stage `'video'` (with optional
    /// caption burn-in inside it, T2534: only when the plan carries
    /// a [`BurnInPlan`] -- the ASS sidecar is written to the temp
    /// dir's deterministic `captions.ass` path and the observed
    /// burn-in runner runs (the concat form, or -- with active
    /// xfade joins, T2561 -- the combined xfade+lut/burn-in runner
    /// from T2551, lut3d before `subtitles` in the one xfade graph);
    /// with optional LUT grading, T2548: only when the plan carries
    /// a [`LutPlan`] -- pre-stage validation resolves the
    /// `crate::color` `lut3d` segment and probe-gates the `lut3d`
    /// filter (the xfade combination likewise runs the T2551
    /// combined runner, T2561, rather than hard-failing); a
    /// sanitized-intensity-`0` carrier is the identity no-op and
    /// keeps the plain observed runners byte-identically),
    /// stage `'mux'`,
    /// optional stage `'sei'` (T2330 M2+M3; only when the plan
    /// carries a non-empty `sei_schedule`: the blocking
    /// `embed_sei_into_mp4_file` pass over the mux partial, whose
    /// report warnings join the runner warning slot below and whose
    /// errors hard-fail), then stage `'finish'` -- under one job-unique
    /// [`crate::export::TempExportDir`] whose `Drop` removes the
    /// scratch tree on every terminal path (spec §5), and return
    /// `settings.output_path`. `settings` is the claimed job's own:
    /// its `output_path` is the finish destination (callers pass the
    /// job settings, as on the legacy path), its `format` names the
    /// video intermediate and its `audio_bitrate_kbps` feeds the mux.
    ///
    /// The `crate::export::run_native_export_stages` orchestrator runs
    /// the same §3 sequence through the plain (blocking) stage
    /// runners, but its docs assign progress, cancellation and the
    /// loudness-fallback warning slot to the queue integrator wrapping
    /// it. This method is that integrator at stage granularity: it
    /// calls the observed stage runners (`run_mixdown_stage_observed`,
    /// `run_loudnorm_two_pass_stage_observed`,
    /// `run_concat_stage_observed`, `run_final_mux_stage_observed`)
    /// one at a time, each with a [`StageObserver`] built per stage
    /// (see `native_stage_observer`) sharing this runner's own cancel
    /// flag ([`ExportRunner::cancel_flag`] -- the same `Arc` that
    /// [`ExportRunner::is_cancelled`] reads and [`cancel_export`] sets),
    /// so it can
    /// (a) forward observer-reported stage-local fractions through
    /// `on_progress` mapped by [`stage_progress01`] (spec §6 weights,
    /// renormalised over the stages that run), monotonically
    /// non-decreasing, with the stage-start `0.0` / stage-end `1.0`
    /// endpoint writes kept as floors (the observed spawns may never
    /// sample exactly `0.0`/`1.0`; loudness reports its internal
    /// `0.0`/`0.5`/`1.0` through the same mapping);
    /// (b) poll the cancel flag before every stage, after the
    /// loudness pass, and before `'finish'` -- and, for the spawned
    /// stages, cancellation also lands mid-stage: the observed
    /// runners check the shared flag at every ≤50 ms poll and kill +
    /// reap the child (spec §7); loudness, whose editor-core passes
    /// are blocking, only honours cancel between its passes; and
    /// (c) degrade a failed loudness stage to the unnormalized
    /// mixdown with the stage-named fallback notice in the runner
    /// warning slot (see [`ExportRunner::take_warning`]), which
    /// [`run_next_in_background_native`] copies onto the job -- the
    /// native mux builder emits no single-pass `-af`, so the raw
    /// mixdown, not a single-pass normalization, is the honest
    /// fallback on this path. Loudnorm on with no mixdown WAV records
    /// the spec's no-audio warning and exports video-only.
    ///
    /// ffmpeg is `config.ffmpeg_program` and must be an existing path
    /// (the stage runners `exists()`-check it before spawning, so a
    /// bare `PATH` name fails named at the first stage that needs it).
    /// The legacy-only runner inputs (`config.wav_path`,
    /// `config.total_frames`, `config.duration_sec`, effects, and
    /// the legacy runner `burn_in_ass` field) are ignored here
    /// (caption burn-in on this path comes from `plan.burn_in`,
    /// T2534): `total_frames == 0` is the expected
    /// native config and must not trip the legacy pipe gate (spec §6).
    /// `plan.duration_sec` is the progress denominator for the
    /// observed video/mux stages (the mixdown observer derives its
    /// own from its clips). Errors are stage-named exactly once
    /// (spec §8; every observed runner prefixes its own errors,
    /// mixdown included); cancel is the bare
    /// [`EXPORT_CANCELLED_ERROR`] -- verified string-equal to the
    /// observed runners' `crate::export::STAGE_CANCELLED_ERROR`, and
    /// mapped onto this layer's constant in `stage_error_or_cancelled`
    /// regardless. Blocking: call on a worker thread. `on_progress`
    /// runs on the calling thread (from the observed spawns' poll
    /// loops and the endpoint floors) and must not panic. The
    /// `'static` bound is the [`StageObserver`] progress shape
    /// (`Arc<dyn Fn(f32) + Send + Sync>`): the sink is shared behind
    /// an `Arc<Mutex<_>>` so each per-stage observer can own it.
    pub fn run_native<P>(
        &self,
        settings: &ExportSettings,
        plan: &NativeExportPlan,
        on_progress: P,
    ) -> Result<PathBuf, String>
    where
        P: FnMut(f32) + Send + 'static,
    {
        self.execute_native(settings, plan, on_progress)
    }

    fn execute_native<P>(
        &self,
        settings: &ExportSettings,
        plan: &NativeExportPlan,
        on_progress: P,
    ) -> Result<PathBuf, String>
    where
        P: FnMut(f32) + Send + 'static,
    {
        // Reused-runner slot discipline, as in `execute`: clear on entry.
        self.set_runner_warning(None);
        if self.is_cancelled() {
            return Err(EXPORT_CANCELLED_ERROR.to_string());
        }
        // Pre-validation before any stage/spawn (spec §8), mirroring
        // `run_native_export_stages`' up-front destination check.
        if settings.output_path.as_os_str().is_empty() {
            return Err("stage 'finish': output path must not be empty".to_string());
        }
        let ffmpeg = PathBuf::from(self.config.ffmpeg_program.clone());
        // Held across every `?` below: drop removes the scratch tree
        // on success, stage error, cancel and unwind alike (spec §5).
        let temp = crate::export::TempExportDir::create("native-export")?;
        let stages_run = plan.stages_run(self.loudnorm);
        let stabilize_index = stages_run
            .iter()
            .position(|stage| *stage == NativeExportStage::Stabilize);
        let mixdown_index = stages_run
            .iter()
            .position(|stage| *stage == NativeExportStage::Mixdown);
        let loudness_index = stages_run
            .iter()
            .position(|stage| *stage == NativeExportStage::Loudness);
        // `plan.stages_run` always appends Video then Mux.
        let video_index = stages_run
            .iter()
            .position(|stage| *stage == NativeExportStage::Video)
            .expect("video stage always runs (plan::stages_run)");
        let mux_index = stages_run
            .iter()
            .position(|stage| *stage == NativeExportStage::Mux)
            .expect("mux stage always runs (plan::stages_run)");
        // Stage 'sei' runs iff the plan carries a non-empty schedule
        // (plan::stages_run); absent otherwise (no embed call at all).
        let sei_index = stages_run
            .iter()
            .position(|stage| *stage == NativeExportStage::Sei);
        // Caption burn-in validation before any stage/spawn (T2534;
        // spec §8 validation-before-spawn, §10.4 probe gate): the
        // `subtitles` filter is probe-gated exactly as in
        // `crate::export::run_native_export_with_options` (the probe
        // exists-checks the program itself, so a missing ffmpeg
        // lands on the same named error). This gate fires before
        // any stage regardless of xfade/concat selection (T2561:
        // the xfade+burn-in hard-fail is gone -- the `'video'` arm
        // below routes that combination through
        // `run_xfade_stage_observed_with_lut_burnin`, T2551). The
        // ASS sidecar itself is written later, just before stage
        // `'video'` consumes it. Skipped entirely (no spawn) when
        // the plan carries no burn-in -- every pre-existing row is
        // byte-identical.
        if plan.burn_in_runs() {
            let subtitles_available = editor_core::ffmpeg::subtitles_filter_available(&ffmpeg);
            if !subtitles_available {
                return Err("stage 'extract': caption burn-in unavailable (ffmpeg has no \
                            'subtitles' filter)"
                    .to_string());
            }
        }
        // Per-sector HSL detection before any stage/spawn (T2748):
        // any plan spec carrying non-identity `hsl_sectors` (the
        // `crate::export::clip_uses_hsl_sectors` predicate the
        // builders and the `.cube` writer key on) selects the
        // observed sector runners at stage `'video'` below -- the
        // plain observed runners would reject such specs by name
        // (`validate_hsl_sectors_dir` lives in `crate::export`).
        // Detection reads the plan specs here (stage `'stabilize'`
        // only rewrites `source`, preserving sector presence), so
        // the `lut3d` probe gate below fires before any stage
        // exactly like the burn-in/LUT gates; the cube files
        // themselves are written beside the mask writes just
        // before stage `'video'`. Absent/identity sectors skip
        // every sector gate (no spawn) -- byte-identical legacy.
        let plan_has_hsl_sectors = plan
            .video_clips
            .iter()
            .any(|clip| crate::export::clip_uses_hsl_sectors(clip));
        // LUT validation before any stage/spawn (T2548; same
        // spec §8/§10.4 discipline): resolve the carrier through
        // `crate::color::lut_export_filter_chain_for_path` -- the
        // single source of intensity sanitization, blank-path and
        // filter-path-escaping rejects, and the honest partial-
        // intensity error -- prefixing its `Err` verbatim under
        // `stage 'video': `. A sanitized-intensity-`0` carrier
        // resolves to `Ok(None)` (the identity segment): it skips
        // every LUT gate below and reaches the plain observed
        // runners byte-identically, exactly like no carrier. A
        // full-strength `Some(segment)` carrier probe-gates the
        // `lut3d` filter exactly as burn-in gates `subtitles`
        // above (the probe exists-checks the program itself, so a
        // missing ffmpeg lands on the same named error). Filter
        // order, matching preview (white balance, then LUT -- see
        // the `lut` field docs) and the export burn-in surgery
        // (`subtitles` segment LAST): the runners splice `lut3d`
        // onto the post-concat/post-xfade `[v]` BEFORE `subtitles`.
        // Skipped entirely (no spawn) when the plan carries no
        // LUT -- every pre-existing row is byte-identical.
        //
        // The `crate::export` lut runners landed in T2551
        // (`run_concat_stage_observed_with_lut_burnin` and
        // `run_xfade_stage_observed_with_lut_burnin` splice the
        // segment before `subtitles`); the `'video'` arm below
        // selects them by this resolved `lut_segment` (T2561: the
        // xfade+LUT hard-fail gate is gone -- xfade+LUT now
        // selects the combined xfade runner there).
        let mut lut_segment: Option<String> = None;
        if plan.lut_runs() {
            let lut = plan
                .lut
                .as_ref()
                .expect("lut_runs iff the lut carrier is present (plan::lut_runs)");
            lut_segment =
                crate::color::lut_export_filter_chain_for_path(&lut.lut_path, lut.intensity)
                    .map_err(|e| format!("stage 'video': {e}"))?;
            // T2748: the sector builders carry no queue-level LUT
            // segment (their per-input `lut3d` splices are the
            // generated sector cubes), so a resolved full-strength
            // queue LUT combined with non-identity sectors rejects
            // by name here -- before the probe -- rather than
            // silently dropping either grade at runner selection.
            // An identity (intensity-`0`) carrier resolves to `None`
            // above and never reaches this reject.
            if lut_segment.is_some() && plan_has_hsl_sectors {
                return Err(
                    "stage 'video': per-sector HSL (hsl_sectors) cannot be combined \
                     with a queue LUT yet: the sector builders carry no queue-level \
                     lut3d segment (remove the LUT or the per-sector HSL adjustments)"
                        .to_string(),
                );
            }
            if lut_segment.is_some() {
                let lut3d_available = editor_core::ffmpeg::lut3d_available(&ffmpeg);
                if !lut3d_available {
                    return Err(
                        "stage 'video': lut3d unavailable (ffmpeg has no 'lut3d' filter)"
                            .to_string(),
                    );
                }
            }
        }
        // Per-sector HSL `lut3d` probe gate before any stage/spawn
        // (T2748): each sector spec splices its generated `.cube`
        // through exactly the `lut3d` filter the queue LUT gate
        // above probe-gates (`editor_core::ffmpeg::lut3d_available`,
        // the `has_filter(names, "lut3d")` convenience -- the probe
        // exists-checks the program itself, so a missing ffmpeg
        // lands on the same named error). Skipped entirely (no
        // spawn) when no plan spec carries non-identity sectors;
        // when a resolved queue LUT is also present the combined
        // reject above has already fired, so this gate covers the
        // sector-only case (an identity LUT carrier included).
        if plan_has_hsl_sectors {
            let lut3d_available = editor_core::ffmpeg::lut3d_available(&ffmpeg);
            if !lut3d_available {
                return Err(
                    "stage 'video': lut3d unavailable (ffmpeg has no 'lut3d' filter)"
                        .to_string(),
                );
            }
        }
        // Shared progress sink: every per-stage observer and every
        // endpoint floor below forwards through this one monotonic
        // guard into `on_progress` (which, on the background path,
        // locks the queue and `set_progress`es the job). Each observer
        // is built fresh for its stage (`native_stage_observer`) but
        // shares this sink and this runner's cancel `Arc`.
        let progress_sink = Arc::new(Mutex::new(NativeProgressSink {
            last: 0.0_f32,
            on_progress,
        }));

        // Stage 'stabilize' -- first, so a missing vidstab filter
        // (probe gate inside the prepare runner) or a missing
        // binary fails before the mixdown encode is spent; its
        // prepared specs (effected sources rewritten at temp
        // intermediates) are what stage 'video' consumes below.
        // Skipped entirely (no probe, plan specs verbatim) when no
        // clip requests stabilization. The observed runner
        // reports coarse 0.0/0.5/1.0 like loudness and honours
        // cancel between its blocking passes (see its docs).
        let mut video_clips = plan.video_clips.clone();
        if let Some(index) = stabilize_index {
            if self.is_cancelled() {
                return Err(EXPORT_CANCELLED_ERROR.to_string());
            }
            forward_sink_progress(&progress_sink, &stages_run, index, 0.0);
            let observer = native_stage_observer(
                self.cancel_flag(),
                &stages_run,
                index,
                Arc::clone(&progress_sink),
            );
            video_clips = crate::export::run_stabilization_prepare_stage_observed(
                &ffmpeg,
                &plan.video_clips,
                &temp,
                &observer,
            )
            .map_err(stage_error_or_cancelled)?;
            if self.is_cancelled() {
                return Err(EXPORT_CANCELLED_ERROR.to_string());
            }
            forward_sink_progress(&progress_sink, &stages_run, index, 1.0);
        }

        // Stage 'mixdown' -- skipped entirely when the plan carries
        // no audio clips (spec §3). The observed runner names every
        // error `stage 'mixdown': ` itself (missing-ffmpeg included),
        // so no wrapping is applied here any more; only its bare
        // cancel string is mapped onto `EXPORT_CANCELLED_ERROR`.
        let mut mixdown_produced = false;
        if !plan.audio_clips.is_empty() {
            if self.is_cancelled() {
                return Err(EXPORT_CANCELLED_ERROR.to_string());
            }
            let index = mixdown_index
                .expect("mixdown stage runs when audio clips are present (plan::stages_run)");
            forward_sink_progress(&progress_sink, &stages_run, index, 0.0);
            let observer = native_stage_observer(
                self.cancel_flag(),
                &stages_run,
                index,
                Arc::clone(&progress_sink),
            );
            crate::audio_mixdown::run_mixdown_stage_observed(
                &ffmpeg,
                &plan.audio_clips,
                &temp.wav_path(),
                &observer,
            )
            .map_err(stage_error_or_cancelled)?;
            mixdown_produced = true;
            forward_sink_progress(&progress_sink, &stages_run, index, 1.0);
        }

        // Stage 'loudness' -- measured two-pass over the mixdown WAV
        // when requested; failure degrades to the unnormalized
        // mixdown plus the warning slot (spec §8.1 fallback matrix as
        // reachable on the native path; see `run_native` docs),
        // never to a failed job by itself. The observed runner
        // reports its internal 0.0/0.5/1.0 through the observer, which
        // maps them through this stage's §6 slice like any other
        // stage-local fraction.
        let mut loudnorm_produced = false;
        if self.loudnorm && mixdown_produced {
            if self.is_cancelled() {
                return Err(EXPORT_CANCELLED_ERROR.to_string());
            }
            let index = loudness_index
                .expect("loudness stage runs when loudnorm is on and a WAV was produced");
            forward_sink_progress(&progress_sink, &stages_run, index, 0.0);
            let observer = native_stage_observer(
                self.cancel_flag(),
                &stages_run,
                index,
                Arc::clone(&progress_sink),
            );
            // T2723/T2748: the plan's target wins over the runner's
            // per leg; either may be None, resolved to the legacy
            // defaults by `resolve_native_loudness_target`.
            let (loudness_target_lufs, loudness_true_peak) = resolve_native_loudness_target(
                plan.loudness_target_lufs,
                plan.loudness_true_peak,
                self.loudness_target_lufs,
                self.loudness_true_peak,
            );
            match crate::export::run_loudnorm_two_pass_stage_observed_with_target(
                &ffmpeg,
                &temp.wav_path(),
                &temp.loudnorm_wav_path(),
                loudness_target_lufs,
                loudness_true_peak,
                &observer,
            ) {
                Ok(()) => loudnorm_produced = true,
                Err(error) => {
                    // Cancel between (or after) the blocking passes:
                    // no fallback encode starts (LOUDNORM spec §8.1
                    // cancel row). The bare cancel string and the
                    // shared flag currently agree; check both so a
                    // future divergence still lands on Cancelled,
                    // never on the fallback warning.
                    if error == crate::export::STAGE_CANCELLED_ERROR || self.is_cancelled() {
                        return Err(EXPORT_CANCELLED_ERROR.to_string());
                    }
                    self.set_runner_warning(Some(native_loudness_fallback_warning(
                        &error,
                    )));
                }
            }
            if self.is_cancelled() {
                return Err(EXPORT_CANCELLED_ERROR.to_string());
            }
            forward_sink_progress(&progress_sink, &stages_run, index, 1.0);
        } else if self.loudnorm {
            // Requested but nothing to measure: no mixdown WAV exists
            // (the only way to reach here without one -- a failed
            // mixdown already returned above).
            self.set_runner_warning(Some(LOUDNORM_NO_AUDIO_WARNING.to_string()));
        }

        // Stage 'video'.
        if self.is_cancelled() {
            return Err(EXPORT_CANCELLED_ERROR.to_string());
        }
        forward_sink_progress(&progress_sink, &stages_run, video_index, 0.0);
        let video_path = temp.video_path_for_format(settings.format);
        let observer = native_stage_observer(
            self.cancel_flag(),
            &stages_run,
            video_index,
            Arc::clone(&progress_sink),
        );
        // T2462: any active xfade join selects the xfade stage
        // runner/builder; empty/all-`None` joins keep the observed
        // concat stage byte-identically. `stages_run` is unchanged
        // either way (the `'video'` stage still runs).
        // T2534: a `plan.burn_in` carrier writes its ASS sidecar to
        // the deterministic temp path (`BurnInPlan::write_ass_in` ->
        // `TempExportDir::captions_ass_path`) and selects the
        // observed burn-in concat runner inside this same `'video'`
        // stage -- no separate stage, no weight change (the
        // `crate::export` burn-in model and the xfade precedent).
        // T2561: with active xfade joins, a LUT segment and/or a
        // burn-in sidecar selects the combined observed xfade
        // runner (T2551: `lut_segment` spliced before the burn-in
        // `subtitles` segment in the one xfade graph). With
        // neither, the else branch below keeps the plain observed
        // xfade runner byte-identically. The pre-stage probes
        // above still gate
        // `subtitles`/`lut3d` availability before any stage.
        // T2548/T2551: without xfade, a full-strength LUT segment
        // selects the lut+burn-in concat runner (lut3d spliced
        // before the burn-in `subtitles` segment).
        // A sanitized-intensity-`0` (identity) carrier resolves to
        // no segment and keeps the plain runners byte-identically.
        let burn_in_ass_path = match &plan.burn_in {
            Some(burn_in) => Some(burn_in.write_ass_in(&temp)?),
            None => None,
        };
        // T2646: masked specs select the masked observed runners
        // (outermost precedence; matte files written first).
        let has_masks = video_clips.iter().any(|clip| !clip.masks.is_empty());
        if has_masks {
            crate::export::write_clip_mask_raw_files(&video_clips, &temp)
                .map_err(stage_error_or_cancelled)?;
        }
        // T2748: sector specs select the observed sector runners;
        // their generated `.cube` files are written beside the
        // mask writes above (same temp dir, same lifecycle --
        // `temp.path()` is the `hsl_sectors_dir` argument) and
        // discarded with `temp`'s Drop like every other scratch
        // file. Absent sectors write nothing and keep the legacy
        // selection below byte-identically.
        let has_hsl_sectors = video_clips
            .iter()
            .any(|clip| crate::export::clip_uses_hsl_sectors(clip));
        if has_hsl_sectors {
            crate::export::write_clip_hsl_sectors_cube_files(&video_clips, &temp)
                .map_err(stage_error_or_cancelled)?;
        }
        // Runner selection is factored into the pure
        // `native_video_runner_kind` matrix (xfade x LUT x burn-in
        // x masks x sectors): sector rows take the T2748 observed
        // twins (burn-in rides as their `Option`), every
        // sector-free row is the pre-T2748 selection verbatim, and
        // the sectors+LUT row is the named reject the pre-stage
        // gate above already fired (kept here so the match stays
        // exhaustive over the matrix).
        let runner_kind = native_video_runner_kind(
            crate::export::xfade_joins_active(&plan.xfade_joins),
            lut_segment.is_some(),
            burn_in_ass_path.is_some(),
            has_masks,
            has_hsl_sectors,
        );
        match runner_kind {
            NativeVideoRunnerKind::HslSectorsWithLutUnsupported => {
                return Err(
                    "stage 'video': per-sector HSL (hsl_sectors) cannot be combined \
                     with a queue LUT yet: the sector builders carry no queue-level \
                     lut3d segment (remove the LUT or the per-sector HSL adjustments)"
                        .to_string(),
                );
            }
            NativeVideoRunnerKind::ConcatHslSectorsBurnin => {
                crate::export::run_concat_stage_observed_with_hsl_sectors_burnin(
                    &ffmpeg,
                    &video_clips,
                    &video_path,
                    temp.path(),
                    burn_in_ass_path.as_deref(),
                    &observer,
                    plan.duration_sec,
                )
                .map_err(stage_error_or_cancelled)?;
            }
            NativeVideoRunnerKind::XfadeHslSectorsBurnin => {
                crate::export::run_xfade_stage_observed_with_hsl_sectors_burnin(
                    &ffmpeg,
                    &video_clips,
                    &plan.xfade_joins,
                    &video_path,
                    temp.path(),
                    burn_in_ass_path.as_deref(),
                    &observer,
                    plan.duration_sec,
                )
                .map_err(stage_error_or_cancelled)?;
            }
            NativeVideoRunnerKind::ConcatMasksHslSectorsBurnin => {
                crate::export::run_concat_stage_observed_with_masks_hsl_sectors_burnin(
                    &ffmpeg,
                    &video_clips,
                    &video_path,
                    temp.path(),
                    temp.path(),
                    burn_in_ass_path.as_deref(),
                    &observer,
                    plan.duration_sec,
                )
                .map_err(stage_error_or_cancelled)?;
            }
            NativeVideoRunnerKind::XfadeMasksHslSectorsBurnin => {
                crate::export::run_xfade_stage_observed_with_masks_hsl_sectors_burnin(
                    &ffmpeg,
                    &video_clips,
                    &plan.xfade_joins,
                    &video_path,
                    temp.path(),
                    temp.path(),
                    burn_in_ass_path.as_deref(),
                    &observer,
                    plan.duration_sec,
                )
                .map_err(stage_error_or_cancelled)?;
            }
            NativeVideoRunnerKind::XfadeMasksLutBurnin => {
                crate::export::run_xfade_stage_observed_with_masks_lut_burnin(
                    &ffmpeg,
                    &video_clips,
                    &plan.xfade_joins,
                    &video_path,
                    temp.path(),
                    lut_segment.as_deref(),
                    burn_in_ass_path.as_deref(),
                    &observer,
                    plan.duration_sec,
                )
                .map_err(stage_error_or_cancelled)?;
            }
            NativeVideoRunnerKind::XfadeMasks => {
                crate::export::run_xfade_stage_observed_with_masks(
                    &ffmpeg,
                    &video_clips,
                    &plan.xfade_joins,
                    &video_path,
                    temp.path(),
                    &observer,
                    plan.duration_sec,
                )
                .map_err(stage_error_or_cancelled)?;
            }
            NativeVideoRunnerKind::ConcatMasksLutBurnin => {
                crate::export::run_concat_stage_observed_with_masks_lut_burnin(
                    &ffmpeg,
                    &video_clips,
                    &video_path,
                    temp.path(),
                    lut_segment.as_deref(),
                    burn_in_ass_path.as_deref(),
                    &observer,
                    plan.duration_sec,
                )
                .map_err(stage_error_or_cancelled)?;
            }
            NativeVideoRunnerKind::ConcatMasksBurnin => {
                crate::export::run_concat_stage_observed_with_masks_burnin(
                    &ffmpeg,
                    &video_clips,
                    &video_path,
                    temp.path(),
                    burn_in_ass_path.as_deref(),
                    &observer,
                    plan.duration_sec,
                )
                .map_err(stage_error_or_cancelled)?;
            }
            NativeVideoRunnerKind::ConcatMasks => {
                crate::export::run_concat_stage_observed_with_masks(
                    &ffmpeg,
                    &video_clips,
                    &video_path,
                    temp.path(),
                    &observer,
                    plan.duration_sec,
                )
                .map_err(stage_error_or_cancelled)?;
            }
            NativeVideoRunnerKind::XfadeLutBurnin => {
                crate::export::run_xfade_stage_observed_with_lut_burnin(
                    &ffmpeg,
                    &video_clips,
                    &plan.xfade_joins,
                    &video_path,
                    lut_segment.as_deref(),
                    burn_in_ass_path.as_deref(),
                    &observer,
                    plan.duration_sec,
                )
                .map_err(stage_error_or_cancelled)?;
            }
            NativeVideoRunnerKind::XfadePlain => {
                crate::export::run_xfade_stage_observed(
                    &ffmpeg,
                    &video_clips,
                    &plan.xfade_joins,
                    &video_path,
                    &observer,
                    plan.duration_sec,
                )
                .map_err(stage_error_or_cancelled)?;
            }
            NativeVideoRunnerKind::ConcatLutBurnin => {
                crate::export::run_concat_stage_observed_with_lut_burnin(
                    &ffmpeg,
                    &video_clips,
                    &video_path,
                    lut_segment.as_deref(),
                    burn_in_ass_path.as_deref(),
                    &observer,
                    plan.duration_sec,
                )
                .map_err(stage_error_or_cancelled)?;
            }
            NativeVideoRunnerKind::ConcatBurnin => {
                crate::export::run_concat_stage_observed_with_burnin(
                    &ffmpeg,
                    &video_clips,
                    &video_path,
                    burn_in_ass_path.as_deref(),
                    &observer,
                    plan.duration_sec,
                )
                .map_err(stage_error_or_cancelled)?;
            }
            NativeVideoRunnerKind::ConcatPlain => {
                crate::export::run_concat_stage_observed(
                    &ffmpeg,
                    &video_clips,
                    &video_path,
                    &observer,
                    plan.duration_sec,
                )
                .map_err(stage_error_or_cancelled)?;
            }
        }
        forward_sink_progress(&progress_sink, &stages_run, video_index, 1.0);

        // Stage 'mux' -- loudness WAV if the two-pass ran, else the
        // raw mixdown WAV if produced, else video-only.
        if self.is_cancelled() {
            return Err(EXPORT_CANCELLED_ERROR.to_string());
        }
        forward_sink_progress(&progress_sink, &stages_run, mux_index, 0.0);
        let wav_opt = if loudnorm_produced {
            Some(temp.loudnorm_wav_path())
        } else if mixdown_produced {
            Some(temp.wav_path())
        } else {
            None
        };
        let partial = temp.partial_output_path(&settings.output_path);
        let observer = native_stage_observer(
            self.cancel_flag(),
            &stages_run,
            mux_index,
            Arc::clone(&progress_sink),
        );
        crate::export::run_final_mux_stage_observed(
            &ffmpeg,
            &video_path,
            wav_opt.as_deref(),
            &partial,
            settings,
            &observer,
            plan.duration_sec,
        )
        .map_err(stage_error_or_cancelled)?;
        forward_sink_progress(&progress_sink, &stages_run, mux_index, 1.0);

        // Stage 'sei' (T2330 M2+M3) -- between 'mux' and 'finish',
        // only when the plan carries a non-empty schedule. The embed
        // is a blocking file pass (no spawn, no observer reports
        // beyond the endpoint floors below; cancel is honoured
        // before/after it, like loudness between its passes). Its
        // errors are already `stage 'sei': `-prefixed by
        // `embed_sei_into_mp4_file` and hard-fail the job (the web
        // embed errors are hard errors, never a fallback). Report
        // warnings join the runner warning slot (appended after any
        // loudness notice), which `run_next_in_background_native`
        // copies onto the job -- the loudnorm-fallback surfacing
        // precedent.
        let mut finish_source = partial;
        if let Some(index) = sei_index {
            if self.is_cancelled() {
                return Err(EXPORT_CANCELLED_ERROR.to_string());
            }
            forward_sink_progress(&progress_sink, &stages_run, index, 0.0);
            let schedule = plan
                .sei_schedule
                .as_ref()
                .expect("sei stage runs only with a non-empty schedule (plan::stages_run)");
            let captioned = temp.captioned_partial_path();
            let report = crate::export::embed_sei_into_mp4_file(
                &finish_source,
                &captioned,
                schedule,
                settings.fps,
            )
            .map_err(stage_error_or_cancelled)?;
            if self.is_cancelled() {
                return Err(EXPORT_CANCELLED_ERROR.to_string());
            }
            if !report.warnings.is_empty() {
                let joined = report.warnings.join("; ");
                let combined = {
                    let mut slot = self.warning_slot_lock();
                    match slot.take() {
                        Some(previous) => format!("{previous}; {joined}"),
                        None => joined,
                    }
                };
                self.set_runner_warning(Some(combined));
            }
            finish_source = captioned;
            forward_sink_progress(&progress_sink, &stages_run, index, 1.0);
        }

        // Stage 'finish' -- promote the partial; the user's previous
        // output stayed untouched until this rename/copy.
        if self.is_cancelled() {
            return Err(EXPORT_CANCELLED_ERROR.to_string());
        }
        crate::export::TempExportDir::finish(&finish_source, &settings.output_path)?;
        Ok(settings.output_path.clone())
    }

    fn execute<P>(
        &self,
        settings: &ExportSettings,
        provider: Option<&mut FrameProviderFn<'_>>,
        on_progress: &mut P,
    ) -> Result<PathBuf, String>
    where
        P: FnMut(ExportProgress),
    {
        // A reused runner must not leak the previous run's warning
        // into this one (T1470 slot discipline): clear on entry.
        self.set_runner_warning(None);
        // Settings validation first, with the native builder's named
        // errors (the same ones the dialog shows), discarded argv and
        // all: editor-core's builder does not check even dimensions.
        // Validation only -- unchanged by effects/loudnorm; the spawned
        // argv below is editor-core's, built from the runner-ctx
        // ([`ExportRunner::runner_ctx_for`]: effects chain plus the
        // loudnorm pref plus caption burn-in from
        // `self.burn_in_ass`, T1518 -- the loudnorm pre-pass below
        // resolves only the wav/loudnorm pair and cannot clobber
        // the caption keys, which `runner_ctx_with` re-reads from
        // the field; see there).
        build_ffmpeg_args(
            settings,
            &VideoInputSpec::Pipe,
            self.config.wav_path.as_deref(),
        )?;
        // Loudnorm Phase-1 pre-pass (T1470, LOUDNORM-RUNNER-SPEC
        // §6/§8.1), before the encode argv is built: resolve the plan,
        // then measure+apply into the scratch `loudnorm.wav` on the
        // two-pass path. Which WAV the ctx carries AND whether its
        // loudnorm key is on are both outputs of this block:
        // two-pass success -> scratch WAV, key off (normalization
        // already in the PCM); single-pass fallback -> original WAV,
        // key on, warning slot set; no-WAV fallback -> no WAV, key
        // off (the builder rejects loudnorm without a WAV), no-audio
        // warning set. The temp guard is held to the end of this fn
        // (renamed below) so the scratch WAV dies on every return
        // path after creation -- success, encode failure, between-
        // pass cancel, unwind.
        let ffmpeg_path = PathBuf::from(self.config.ffmpeg_program.clone());
        let plan = loudnorm_plan(
            self.config.wav_path.as_deref(),
            self.loudnorm,
            ffmpeg_path.exists(),
        );
        let mut encode_wav_path = self.config.wav_path.clone();
        let mut ctx_loudnorm = self.loudnorm;
        let mut loudnorm_temp: Option<LoudnormTempWav> = None;
        match plan {
            LoudnormPlan::Off => {}
            LoudnormPlan::SinglePassFallback { reason } => {
                if self.config.wav_path.is_some() {
                    ctx_loudnorm = true;
                    self.set_runner_warning(Some(loudnorm_fallback_warning(&reason)));
                } else {
                    ctx_loudnorm = false;
                    self.set_runner_warning(Some(LOUDNORM_NO_AUDIO_WARNING.to_string()));
                }
            }
            LoudnormPlan::TwoPass { source_wav } => {
                // Cancel + timeout (T1642/T1632, spec §6.4/§5): both
                // passes are the editor-core `*_with_timeout_and_cancel`
                // runners over the unchanged `loudnorm_prepass_timeout`
                // budget, sharing this runner's own flag
                // (`self.cancel_flag()` -- the same `Arc<AtomicBool>`
                // behind `is_cancelled` / `cancel_export`), so a cancel
                // lands before spawn and at every timed poll mid-pass,
                // not only when the pass returns. The between-pass
                // checks here and the post-argv check below stay as
                // backstop. A timeout comes back as a plain `Err` and
                // takes the same single-pass fallback below (§6
                // taxonomy for `measure_loudnorm` /
                // `apply_loudnorm_to_wav`), never a hard fail -- but a
                // cancel returns the bare `"export cancelled"` string
                // (== [`EXPORT_CANCELLED_ERROR`]), mapped to the
                // cancelled return BEFORE any fallback in both `Err`
                // arms below (exact-string check OR the flag currently
                // set), so a mid-pass cancel can never degrade to
                // single-pass nor land `Failed`.
                if self.is_cancelled() {
                    return Err(EXPORT_CANCELLED_ERROR.to_string());
                }
                let loudnorm_timeout = loudnorm_prepass_timeout(
                    self.config.duration_sec,
                    editor_core::ffmpeg::runner_timeout_override(),
                );
                let cancel_flag = self.cancel_flag();
                let cancel_token = Some(&*cancel_flag);
                loudnorm_temp = Some(LoudnormTempWav::new(loudnorm_temp_wav_path()));
                match editor_core::audio_probe::measure_loudnorm_with_timeout_and_cancel(
                    &ffmpeg_path,
                    &source_wav,
                    loudnorm_timeout,
                    cancel_token,
                ) {
                    Err(error) => {
                        if error == EXPORT_CANCELLED_ERROR || self.is_cancelled() {
                            return Err(EXPORT_CANCELLED_ERROR.to_string());
                        }
                        ctx_loudnorm = true;
                        self.set_runner_warning(Some(loudnorm_fallback_warning(&error)));
                    }
                    Ok(measured) => {
                        if self.is_cancelled() {
                            return Err(EXPORT_CANCELLED_ERROR.to_string());
                        }
                        let temp_path = loudnorm_temp
                            .as_ref()
                            .expect("temp guard created above")
                            .path()
                            .to_path_buf();
                        match editor_core::audio_probe::apply_loudnorm_to_wav_with_target_and_timeout_and_cancel(
                            &ffmpeg_path,
                            &source_wav,
                            &temp_path,
                            &measured,
                            // T2723: runner target, None = legacy
                            // defaults resolved here at the call site.
                            self.loudness_target_lufs.unwrap_or(
                                editor_core::audio_probe::DEFAULT_LOUDNORM_TARGET_LUFS,
                            ),
                            self.loudness_true_peak.unwrap_or(
                                editor_core::audio_probe::DEFAULT_LOUDNORM_TRUE_PEAK_DBTP,
                            ),
                            loudnorm_timeout,
                            cancel_token,
                        ) {
                            Err(error) => {
                                if error == EXPORT_CANCELLED_ERROR || self.is_cancelled() {
                                    return Err(EXPORT_CANCELLED_ERROR.to_string());
                                }
                                ctx_loudnorm = true;
                                self.set_runner_warning(Some(loudnorm_fallback_warning(&error)));
                            }
                            Ok(()) => {
                                if self.is_cancelled() {
                                    return Err(EXPORT_CANCELLED_ERROR.to_string());
                                }
                                encode_wav_path = Some(temp_path);
                                ctx_loudnorm = false;
                            }
                        }
                    }
                }
            }
        }
        // RAII temp lifetime: binding the guard under this name keeps
        // it alive until `execute` returns, past the encode, so the
        // scratch WAV is removed on success/failure/cancel alike
        // (the ctx below carries its path as a string; the file
        // must outlive the encode spawn that reads it).
        let _loudnorm_temp_guard = loudnorm_temp;
        let ctx = self.runner_ctx_with(settings, encode_wav_path.as_deref(), ctx_loudnorm)?;
        let args = build_editor_core_ffmpeg_args_for_ctx(&ctx)?;
        if self.is_cancelled() {
            return Err(EXPORT_CANCELLED_ERROR.to_string());
        }
        let frame_provider: &mut FrameProviderFn<'_> = match provider {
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
/// A non-fatal warning the runner recorded during the run (T1470,
/// e.g. the loudnorm single-pass fallback notice) is copied onto the
/// job via [`ExportQueue::set_warning`] before that write-back, so
/// it survives on the terminal job. The returned handle yields the
/// claimed job's id.
///
/// Single-flight (T973): returns `None` -- dropping `frame_provider`
/// uncalled and spawning no ffmpeg -- when a job is already
/// [`JobState::Running`], without claiming or changing any state. The
/// check happens inside the shared claim, under the queue lock.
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
        queue.claim_next_single_flight()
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
            let warning = runner.take_warning();
            {
                let mut queue = lock_queue(&worker_queue);
                if runner.is_cancelled() {
                    queue.finish_as_cancelled(id);
                } else {
                    // T1470: surface the runner's recorded warning
                    // (e.g. loudnorm fallback) on the job before the
                    // terminal write-back; `set_warning` accepts any
                    // existing job, and a user-cancelled job keeps
                    // `Cancelled` through finish_claimed below.
                    if let Some(warning) = warning {
                        queue.set_warning(id, Some(warning));
                    }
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

/// One stage of the native-direct export pipeline
/// (EXPORT-RUNNER-INTEGRATION-SPEC §3), in execution order. `'finish'`
/// (the temp-to-output promotion) carries no progress weight of its
/// own -- `'mux'` completing already reports the full fraction -- so
/// it is not a variant here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NativeExportStage {
    /// Stage `'stabilize'`: per-clip two-pass vidstab prepare
    /// (`crate::export::run_stabilization_prepare_stage_observed`:
    /// probe-gated detect + transform into temp intermediates,
    /// coarse `0.0`/`0.5`/`1.0` fractions like loudness). Runs
    /// only when some plan clip requests stabilization; skipped
    /// entirely otherwise (no probe spawn).
    Stabilize,
    /// Stage `'mixdown'`: timeline audio rendered to one WAV
    /// (`crate::audio_mixdown::run_mixdown_stage_observed`); skipped
    /// entirely for a video-only plan.
    Mixdown,
    /// Stage `'loudness'`: measured two-pass loudnorm over the
    /// mixdown WAV (`crate::export::run_loudnorm_two_pass_stage_observed`,
    /// measure+apply combined -- the observed runner reports coarse
    /// stage-local `0.0`/`0.5`/`1.0` fractions, so the LOUDNORM
    /// table's measure 3% + apply 2% arrive inside this stage's
    /// single 5% slice).
    /// Runs only when loudnorm was requested and a WAV was produced.
    Loudness,
    /// Stage `'video'`: cuts-only concat of the video clips
    /// (`crate::export::run_concat_stage_observed`).
    Video,
    /// Stage `'mux'`: video intermediate (+ optional WAV) muxed to
    /// the scratch partial (`crate::export::run_final_mux_stage_observed`).
    Mux,
    /// Stage `'sei'` (T2330 M2+M3): in-stream CEA-608 embed over the
    /// mux partial (`crate::export::embed_sei_into_mp4_file` into
    /// the captioned partial; no ffmpeg spawn, no observer reports
    /// beyond the stage-endpoint floors). Runs only when the plan
    /// carries a non-empty `sei_schedule`; skipped entirely
    /// otherwise.
    Sei,
}

/// Spec progress weight of one native stage (EXPORT §6, with the
/// LOUDNORM §6.4 native row): mixdown 10%, loudness 5% (measure 3% +
/// apply 2%), video 80%, and mux 10% -- except 5% when loudness runs,
/// keeping the loudness row at exactly 100% (10+3+2+80+5) before
/// renormalisation over the stages that actually run. When the
/// `'stabilize'` stage runs it takes 10% from `'video'` (70% + 10%
/// stabilize), so every pre-existing row is byte-identical:
/// stabilization is the only conditional slice that renormalises
/// the already-pinned weights. When the `'sei'` stage runs (T2330)
/// it takes half of the mux slice -- carved from `'mux'` only, the
/// vidstab precedent -- so mux and sei each carry half of what mux
/// alone would carry (5% + 5% without loudness, 2.5% + 2.5% with),
/// and every row without `'sei'` is byte-identical.
fn native_stage_weight(
    stage: NativeExportStage,
    loudness_runs: bool,
    stabilization_runs: bool,
    sei_runs: bool,
) -> f32 {
    // The mux slice before any sei carve.
    let mux_slice = if loudness_runs { 0.05 } else { 0.10 };
    match stage {
        NativeExportStage::Stabilize => 0.10,
        NativeExportStage::Mixdown => 0.10,
        NativeExportStage::Loudness => 0.05,
        NativeExportStage::Video => {
            if stabilization_runs {
                0.70
            } else {
                0.80
            }
        }
        NativeExportStage::Mux => {
            if sei_runs {
                mux_slice / 2.0
            } else {
                mux_slice
            }
        }
        NativeExportStage::Sei => mux_slice / 2.0,
    }
}

/// Map a stage-local fraction onto the job's overall `progress01`
/// (EXPORT-RUNNER-INTEGRATION-SPEC §6): stages before `stage_index`
/// contribute their full spec weight, the indexed stage contributes
/// `stage_fraction` of its weight, and the sum is renormalised over
/// `stages_run` (so a skipped mixdown stage hands its share to the
/// stages that do run) and clamped to `0.0..=1.0` (a fraction above
/// 1, a negative fraction, or a non-finite fraction follows
/// [`clamp_progress01`]: >1 clamps, non-finite reads as 0).
///
/// `stage_index` is the position of the reporting stage within
/// `stages_run`. An index past the end of `stages_run` reads as
/// "past the last stage" (`1.0`); an empty run list is degenerate
/// and reads as `0.0`. Pure and monotonic in `stage_fraction` for a
/// fixed stage, and non-decreasing across stage boundaries in run
/// order; callers forwarding out-of-order reports additionally keep
/// a running maximum (see `forward_native_progress`), so the job
/// percent never regresses (spec §6/§13.10).
pub fn stage_progress01(
    stage_index: usize,
    stages_run: &[NativeExportStage],
    stage_fraction: f32,
) -> f32 {
    if stages_run.is_empty() {
        return 0.0;
    }
    if stage_index >= stages_run.len() {
        return 1.0;
    }
    let loudness_runs = stages_run.contains(&NativeExportStage::Loudness);
    let stabilization_runs = stages_run.contains(&NativeExportStage::Stabilize);
    let sei_runs = stages_run.contains(&NativeExportStage::Sei);
    let total: f32 = stages_run
        .iter()
        .map(|stage| {
            native_stage_weight(*stage, loudness_runs, stabilization_runs, sei_runs)
        })
        .sum();
    if total.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) {
        return 0.0;
    }
    let mut completed: f32 = stages_run[..stage_index]
        .iter()
        .map(|stage| {
            native_stage_weight(*stage, loudness_runs, stabilization_runs, sei_runs)
        })
        .sum();
    completed += clamp_progress01(stage_fraction)
        * native_stage_weight(
            stages_run[stage_index],
            loudness_runs,
            stabilization_runs,
            sei_runs,
        );
    clamp_progress01(completed / total)
}

/// Map one stage-local fraction onto the monotonic overall fraction:
/// the pure core of every native progress forward (endpoint floors
/// and observer reports alike). `last` only ever moves forward
/// (spec §6's guard against jittery or out-of-order stage reports);
/// the returned value is the guarded one.
fn monotonic_stage_progress(
    last: &mut f32,
    stage_index: usize,
    stages_run: &[NativeExportStage],
    stage_fraction: f32,
) -> f32 {
    let next = stage_progress01(stage_index, stages_run, stage_fraction);
    *last = (*last).max(next);
    *last
}

/// Forward one [`stage_progress01`] update through `on_progress`,
/// keeping the reported fraction monotonic non-decreasing per job
/// (see [`monotonic_stage_progress`]).
fn forward_native_progress<P>(
    last: &mut f32,
    stages_run: &[NativeExportStage],
    stage_index: usize,
    stage_fraction: f32,
    on_progress: &mut P,
) where
    P: FnMut(f32),
{
    let overall = monotonic_stage_progress(last, stage_index, stages_run, stage_fraction);
    on_progress(overall);
}

/// Shared native-progress sink (`execute_native`): the monotonic
/// `last` and the caller's `on_progress` behind one lock, so the
/// per-stage [`StageObserver`] closures (`Arc<dyn Fn(f32) + Send +
/// Sync>`, calling from the observed spawns' poll loops on the
/// `execute_native` thread) and the endpoint-floor forwards all
/// funnel through the same guard into the same callback -- which on
/// the background path is the queue `set_progress` closure.
struct NativeProgressSink<P> {
    last: f32,
    on_progress: P,
}

impl<P> NativeProgressSink<P>
where
    P: FnMut(f32),
{
    /// Forward one stage-local fraction (see
    /// [`monotonic_stage_progress`]).
    fn forward(
        &mut self,
        stages_run: &[NativeExportStage],
        stage_index: usize,
        stage_fraction: f32,
    ) {
        forward_native_progress(
            &mut self.last,
            stages_run,
            stage_index,
            stage_fraction,
            &mut self.on_progress,
        );
    }
}

/// Forward one endpoint-floor update through the shared sink (the
/// stage-start `0.0` / stage-end `1.0` writes `execute_native` keeps
/// around each observed stage call).
fn forward_sink_progress<P>(
    sink: &Arc<Mutex<NativeProgressSink<P>>>,
    stages_run: &[NativeExportStage],
    stage_index: usize,
    stage_fraction: f32,
) where
    P: FnMut(f32),
{
    let mut sink = sink.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    sink.forward(stages_run, stage_index, stage_fraction);
}

/// Build the [`StageObserver`] for one stage run: `cancelled` is the
/// runner's own shared flag (`cancelled` at the call site is
/// [`ExportRunner::cancel_flag`], the same `Arc` behind
/// [`ExportRunner::is_cancelled`] / [`ExportRunner::cancel`], so
/// `cancel_export` stops the stage at its next poll), and the
/// progress closure maps each stage-local fraction through
/// [`stage_progress01`] for `stage_index` over `stages_run` and
/// forwards it monotonically through the shared sink.
fn native_stage_observer<P>(
    cancelled: Arc<AtomicBool>,
    stages_run: &[NativeExportStage],
    stage_index: usize,
    sink: Arc<Mutex<NativeProgressSink<P>>>,
) -> StageObserver
where
    P: FnMut(f32) + Send + 'static,
{
    let stages_run = stages_run.to_vec();
    let progress: Arc<dyn Fn(f32) + Send + Sync> = Arc::new(move |fraction: f32| {
        let mut sink = sink.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        sink.forward(&stages_run, stage_index, fraction);
    });
    StageObserver::new(progress, cancelled)
}

/// Map an observed stage runner's error onto this layer's naming:
/// its bare cancel string (`crate::export::STAGE_CANCELLED_ERROR`,
/// spec §8 "[no prefix; §7]" -- verified string-equal to
/// [`EXPORT_CANCELLED_ERROR`], both `"export cancelled"`) becomes
/// this layer's constant; every other (already stage-prefixed)
/// error passes through verbatim. The background write-back
/// additionally keys `Cancelled` off `runner.is_cancelled()`, so a
/// cancel is never recorded as `Failed` either way.
fn stage_error_or_cancelled(error: String) -> String {
    if error == crate::export::STAGE_CANCELLED_ERROR {
        EXPORT_CANCELLED_ERROR.to_string()
    } else {
        error
    }
}

/// One resolved loudness target pair: `(target_lufs,
/// true_peak)` after the plan/runner/default precedence in
/// `resolve_native_loudness_target` has been applied per leg.
type ResolvedLoudnessTarget = (f64, f64);

/// Resolve the loudness target pair stage `'loudness'` applies
/// (T2723, factored for T2748 verification): per leg, the plan's
/// target wins over the runner's ([`ExportRunner::loudness_target_lufs`]
/// / `loudness_true_peak`), and a leg neither carries resolves to
/// the legacy editor-core default at this call site -- deliberately
/// `Option`-first, never a derived `0.0` (the sanitize clamp would
/// read that as a `-5` LUFS / `0` dBTP target instead of "unset").
/// Pure.
fn resolve_native_loudness_target(
    plan_target_lufs: Option<f64>,
    plan_true_peak: Option<f64>,
    runner_target_lufs: Option<f64>,
    runner_true_peak: Option<f64>,
) -> ResolvedLoudnessTarget {
    (
        plan_target_lufs
            .or(runner_target_lufs)
            .unwrap_or(editor_core::audio_probe::DEFAULT_LOUDNORM_TARGET_LUFS),
        plan_true_peak
            .or(runner_true_peak)
            .unwrap_or(editor_core::audio_probe::DEFAULT_LOUDNORM_TRUE_PEAK_DBTP),
    )
}

/// Which observed stage-`'video'` runner `execute_native` selects
/// (T2748): the pure selection matrix over xfade-active, resolved
/// queue-LUT segment present, burn-in sidecar present, any masked
/// spec, and any non-identity per-sector-HSL spec. The sector rows
/// are the T2748 `crate::export` observed twins (burn-in rides as
/// their `Option<Path>` argument); every sector-free row is the
/// pre-T2748 selection verbatim, so absent sectors keep the
/// legacy runners byte-identically.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NativeVideoRunnerKind {
    /// No sectors, no masks, no xfade, no LUT, no burn-in:
    /// `run_concat_stage_observed`.
    ConcatPlain,
    /// Burn-in only: `run_concat_stage_observed_with_burnin`.
    ConcatBurnin,
    /// Resolved LUT segment (burn-in rides as `Option`):
    /// `run_concat_stage_observed_with_lut_burnin`.
    ConcatLutBurnin,
    /// Active xfade joins only: `run_xfade_stage_observed`.
    XfadePlain,
    /// Xfade with a LUT segment and/or burn-in (both `Option`s):
    /// `run_xfade_stage_observed_with_lut_burnin`.
    XfadeLutBurnin,
    /// Masked concat only: `run_concat_stage_observed_with_masks`.
    ConcatMasks,
    /// Masked concat + burn-in:
    /// `run_concat_stage_observed_with_masks_burnin`.
    ConcatMasksBurnin,
    /// Masked concat + resolved LUT segment (burn-in `Option`):
    /// `run_concat_stage_observed_with_masks_lut_burnin`.
    ConcatMasksLutBurnin,
    /// Masked xfade only: `run_xfade_stage_observed_with_masks`.
    XfadeMasks,
    /// Masked xfade with a LUT segment and/or burn-in (both
    /// `Option`s): `run_xfade_stage_observed_with_masks_lut_burnin`.
    XfadeMasksLutBurnin,
    /// Sector concat (burn-in `Option`):
    /// `run_concat_stage_observed_with_hsl_sectors_burnin`.
    ConcatHslSectorsBurnin,
    /// Sector xfade (burn-in `Option`):
    /// `run_xfade_stage_observed_with_hsl_sectors_burnin`.
    XfadeHslSectorsBurnin,
    /// Masked sector concat (burn-in `Option`):
    /// `run_concat_stage_observed_with_masks_hsl_sectors_burnin`.
    ConcatMasksHslSectorsBurnin,
    /// Masked sector xfade (burn-in `Option`):
    /// `run_xfade_stage_observed_with_masks_hsl_sectors_burnin`.
    XfadeMasksHslSectorsBurnin,
    /// Non-identity sectors + a resolved queue LUT segment: no
    /// sector builder carries a queue-level `lut3d` segment, so
    /// `execute_native` rejects this row by name (pre-stage)
    /// rather than silently dropping either grade.
    HslSectorsWithLutUnsupported,
}

/// The stage-`'video'` runner-selection matrix (T2748): pure map
/// from `(xfade_active, has_lut_segment, has_burn_in, has_masks,
/// has_hsl_sectors)` to [`NativeVideoRunnerKind`]. Sectors are
/// outermost after the unsupported sectors+LUT row (their
/// observed twins take burn-in as an `Option`, so burn-in never
/// splits a sector row); with no sectors the rows reproduce the
/// pre-T2748 `execute_native` if-chain exactly -- masked xfade
/// collapses LUT-or-burn-in into the combined runner, masked
/// concat splits LUT (combined runner, burn-in `Option`) from
/// burn-in-only, and plain xfade collapses LUT-or-burn-in the
/// same way. Pure: no filesystem, process, or environment access.
fn native_video_runner_kind(
    xfade_active: bool,
    has_lut_segment: bool,
    has_burn_in: bool,
    has_masks: bool,
    has_hsl_sectors: bool,
) -> NativeVideoRunnerKind {
    if has_hsl_sectors && has_lut_segment {
        return NativeVideoRunnerKind::HslSectorsWithLutUnsupported;
    }
    if has_hsl_sectors {
        return match (xfade_active, has_masks) {
            (true, true) => NativeVideoRunnerKind::XfadeMasksHslSectorsBurnin,
            (true, false) => NativeVideoRunnerKind::XfadeHslSectorsBurnin,
            (false, true) => NativeVideoRunnerKind::ConcatMasksHslSectorsBurnin,
            (false, false) => NativeVideoRunnerKind::ConcatHslSectorsBurnin,
        };
    }
    if has_masks && xfade_active {
        if has_lut_segment || has_burn_in {
            NativeVideoRunnerKind::XfadeMasksLutBurnin
        } else {
            NativeVideoRunnerKind::XfadeMasks
        }
    } else if has_masks && has_lut_segment {
        NativeVideoRunnerKind::ConcatMasksLutBurnin
    } else if has_masks && has_burn_in {
        NativeVideoRunnerKind::ConcatMasksBurnin
    } else if has_masks {
        NativeVideoRunnerKind::ConcatMasks
    } else if xfade_active {
        if has_lut_segment || has_burn_in {
            NativeVideoRunnerKind::XfadeLutBurnin
        } else {
            NativeVideoRunnerKind::XfadePlain
        }
    } else if has_lut_segment {
        NativeVideoRunnerKind::ConcatLutBurnin
    } else if has_burn_in {
        NativeVideoRunnerKind::ConcatBurnin
    } else {
        NativeVideoRunnerKind::ConcatPlain
    }
}

/// Stage-named fallback notice for a failed native loudness stage
/// (LOUDNORM-RUNNER-SPEC §8.2 slot): `stage_error` already carries
/// the single `stage 'loudness': ` prefix from
/// `crate::export::run_loudnorm_two_pass_stage_observed`, so the notice keeps
/// exactly one prefix and says plainly what shipped instead -- the
/// unnormalized mixdown, because the native mux builder emits no
/// single-pass loudnorm `-af` (the legacy ctx path's single-pass
/// fallback wording would be false here).
fn native_loudness_fallback_warning(stage_error: &str) -> String {
    format!("{stage_error}; exporting the unnormalized mixdown instead")
}

/// Caption burn-in carrier for [`NativeExportPlan`] stage `'video'`
/// (T2534, spec §10.5 Phase 3 queue side): a plain-data snapshot of
/// everything the `'video'` stage needs to draw captions into the
/// picture -- the cue text source and the ASS style. The cues are
/// the text source (not plain text): `crate::captions` ASS writers
/// take `&[CaptionCueView]` (`build_ass_with_style` /
/// `build_ass(cues)`), and app-side derivation is
/// `timeline.subtitles` -> `CaptionCueView::from_model` per cue (the
/// extractor's exact cue derivation in
/// `crate::export::run_native_export_with_options`, the `'sei'`
/// precedent) -- see the app-wiring follow-up on
/// [`NativeExportPlan::burn_in`]. The style is the full
/// `crate::captions::AssStyle` snapshot (font name/size, primary
/// colour, outline, alignment, PlayRes) copied verbatim; the panel
/// owns the live value (`CaptionsPanelState::ass_style`), this
/// carrier only freezes it for the job. No output path is carried:
/// the sidecar path is derived deterministically inside the job's
/// temp dir at run time ([`BurnInPlan::ass_path_in`]), like every
/// other stage scratch path.
///
/// Deliberately *not* persisted: `ExportSettings` carries no
/// burn-in field (verified: output geometry/bitrates/format plus
/// `sei_embed` only) and the dialog toggle is dialog-state only
/// (the loudnorm/range precedent), so
/// [`ExportSettingsSnapshot`] and every persisted golden are
/// unchanged by this carrier -- plans are built at export start and
/// never serialized.
#[derive(Debug, Clone, PartialEq)]
pub struct BurnInPlan {
    /// Caption cues to burn in, verbatim (start/end/text/speaker;
    /// blank/degenerate cues are dropped by the ASS builder at
    /// write time, exactly as in `crate::captions::build_ass`).
    pub cues: Vec<crate::captions::CaptionCueView>,
    /// ASS style snapshot, verbatim (sanitized by
    /// `build_ass_with_style` at write time).
    pub style: crate::captions::AssStyle,
}

impl BurnInPlan {
    /// A burn-in carrier from verbatim cues + style (no
    /// validation or sanitizing here: cue selection/sorting and
    /// style sanitizing are the ASS builder's, at write time).
    pub fn new(
        cues: Vec<crate::captions::CaptionCueView>,
        style: crate::captions::AssStyle,
    ) -> Self {
        Self { cues, style }
    }

    /// A burn-in carrier from verbatim cues with the default ASS
    /// style (`AssStyle::default()` -- the former fixed T722
    /// style, so [`Self::write_ass_in`] output matches
    /// `crate::captions::build_ass`).
    pub fn from_cues(cues: Vec<crate::captions::CaptionCueView>) -> Self {
        Self::new(cues, crate::captions::AssStyle::default())
    }

    /// Settings-toggle form of [`Self::new`] (T2534): `enabled ==
    /// false` yields `None` (no burn-in -- the byte-identical legacy
    /// plan); `true` keeps `cues`/`style` verbatim as `Some`. The
    /// `enabled` flag is the dialog/export toggle the plan builders
    /// already pattern-match on (`ExportSettings::sei_embed` for
    /// `'sei'`; for burn-in the dialog-state `burn_in_captions`,
    /// which is deliberately not an `ExportSettings` field -- see
    /// the struct docs).
    pub fn from_enabled(
        enabled: bool,
        cues: Vec<crate::captions::CaptionCueView>,
        style: crate::captions::AssStyle,
    ) -> Option<Self> {
        enabled.then(|| Self::new(cues, style))
    }

    /// The deterministic ASS sidecar path for this carrier inside
    /// one job temp dir: `TempExportDir::captions_ass_path()`
    /// (`<temp>/captions.ass`, the spec §5 scratch-layout name --
    /// the same naming pattern as `wav_path()` /
    /// `captioned_partial_path()`). Pure naming: writes nothing.
    pub fn ass_path_in(&self, temp: &crate::export::TempExportDir) -> PathBuf {
        temp.captions_ass_path()
    }

    /// Write this carrier's ASS sidecar into `temp` at
    /// [`Self::ass_path_in`] and return that path (truncating any
    /// pre-existing file there, like `captions::write_ass_file`):
    /// the document is `captions::build_ass_with_style(&cues,
    /// &style)` (style sanitized inside the builder; an empty cue
    /// list writes the bare header document with an empty
    /// `[Events]` section). `temp` already exists (the caller
    /// created it), so no parent creation is needed. Errors name
    /// the `stage 'video'` stage (the sidecar feeds stage
    /// `'video'`'s `subtitles` filter) and the path. Blocking file
    /// IO only -- no ffmpeg spawn.
    pub fn write_ass_in(
        &self,
        temp: &crate::export::TempExportDir,
    ) -> Result<PathBuf, String> {
        let path = self.ass_path_in(temp);
        let ass = crate::captions::build_ass_with_style(&self.cues, &self.style);
        std::fs::write(&path, ass).map_err(|e| {
            format!("stage 'video': failed to write ASS file {}: {e}", path.display())
        })?;
        Ok(path)
    }
}

/// LUT carrier for [`NativeExportPlan`] stage `'video'` (T2548,
/// MIGRATION 3.6.5 queue side): a plain-data snapshot of the picked
/// `.cube` file and its blend intensity -- the two values the
/// preview path already holds app-side on
/// `crate::color::LutPickerState` (`selected_path` +
/// `intensity`/`sanitized_intensity()`; there is no per-clip LUT
/// field on the model -- verified: `model.rs` has no LUT field,
/// the picker is app-level state applied to the retained preview
/// frame under the `lut_should_apply` fingerprint guard). The app
/// follow-up freezes `LutPickerState::selected_path` (clone) and
/// `LutPickerState::sanitized_intensity()` into this carrier at
/// export start (exact hunks in the T2548 report); this carrier
/// stores them verbatim and sanitizes nothing itself -- intensity
/// sanitization, blank/escape rejects and segment building are
/// `crate::color::lut_export_filter_chain_for_path`'s, resolved
/// in `execute_native` pre-stage validation (see the `lut` field
/// docs on [`NativeExportPlan`]).
///
/// Deliberately *not* persisted: `ExportSettings` carries no LUT
/// field (verified: output geometry/bitrates/format plus
/// `sei_embed` only) and the picker is app state, so
/// [`ExportSettingsSnapshot`] and every persisted golden are
/// unchanged by this carrier -- plans are built at export start
/// and never serialized (the [`BurnInPlan`] precedent).
#[derive(Debug, Clone, PartialEq)]
pub struct LutPlan {
    /// Path of the `.cube` file to grade with, verbatim (the
    /// picker-stored absolute path; existence is the eventual
    /// runner's/`lut3d` filter's concern -- validation here is
    /// the color segment builder's blank/escape rejects, plus
    /// the pre-stage `lut3d` probe gate in `execute_native`).
    pub lut_path: PathBuf,
    /// Blend intensity, verbatim (sanitized by the segment
    /// builder at validation time: sanitized `0` is the identity
    /// no-op, `>= 0.999` is full-strength `lut3d`, anything
    /// between is the builder's named partial-intensity error
    /// -- see the `lut` field docs).
    pub intensity: f32,
}

impl LutPlan {
    /// A LUT carrier from a verbatim `.cube` path + intensity
    /// (no validation or sanitizing here: both are the segment
    /// builder's, at `execute_native` validation time).
    pub fn new(lut_path: impl Into<PathBuf>, intensity: f32) -> Self {
        Self {
            lut_path: lut_path.into(),
            intensity,
        }
    }
}

/// The extracted native-export plan a queue job runs (T1535,
/// EXPORT-RUNNER-INTEGRATION-SPEC §12 Phase 1/2): exactly the
/// extractor's output -- the cuts-only video specs, the mixdown
/// clips, and the timeline duration -- produced synchronously
/// app-side before enqueueing (spec §12 Phase 2 routing; extractor
/// errors are named `stage 'extract':` failures before any job is
/// started, never a queue concern). [`run_next_in_background_native`]
/// carries it onto the worker thread; the job itself still supplies
/// the [`ExportSettings`] (output path/format/audio bitrate) at
/// claim time, exactly like the legacy runners. The T2330
/// `sei_schedule` carrier, the T2534 `burn_in` carrier, the
/// T2548 `lut` carrier, the T2723 loudness target fields, and
/// the T3075 `caption_track_id` carrier ride the same struct
/// (populated app-side after the `From` tuple conversion, which
/// yields `None` for all of them -- see the field docs).
#[derive(Debug, Clone, PartialEq)]
pub struct NativeExportPlan {
    /// Video clips for stage `'video'`, in concat (slice) order.
    pub video_clips: Vec<crate::export::ExportClipSpec>,
    /// Audio clips for stage `'mixdown'`; empty means video-only
    /// (the mixdown and loudness stages are skipped entirely).
    pub audio_clips: Vec<crate::audio_mixdown::MixdownClip>,
    /// Timeline duration in seconds (the extractor's
    /// `max(max_clip_end, duration)`): the spec §6 progress
    /// denominator for the observed video/mux stages (their
    /// `-progress` `out_time` samples are divided by it). The
    /// observed mixdown runner derives its own denominator from its
    /// clips, and loudness reports coarse internal fractions.
    pub duration_sec: f64,
    /// Per-frame CEA-608 schedule for stage `'sei'` (T2330 M2+M3):
    /// `Some` of a non-empty map runs the embed between `'mux'` and
    /// `'finish'`; `None` (the [`Self::new`] / `From`-tuple default)
    /// or `Some` of an empty map skips the stage entirely. App
    /// wiring follow-up (exact hunks in the T2330 report): the app
    /// extractor path builds the plan via `NativeExportPlan::from`
    /// (tuple), which yields `None` here, so until the app computes
    /// `crate::captions::caption_frame_schedule(cues, settings.fps)`
    /// from the project subtitles when
    /// `ExportSettings::sei_embed` is set and assigns it (directly
    /// or via [`Self::with_sei_schedule`]) before
    /// `run_next_in_background_native`, this stage is dormant on the
    /// queue path. (The `crate::export` one-call orchestrator
    /// already populates its twin carrier from the same flag.)
    pub sei_schedule: Option<BTreeMap<u64, crate::captions::Cc608Pair>>,
    /// Per-spec-boundary xfade joins for stage `'video'` (T2462,
    /// Model B): parallel to [`Self::video_clips`] —
    /// `xfade_joins[i]` joins clip `i` to clip `i + 1`, `Some` for
    /// an `xfade` transition and `None` for a plain/speed-segment
    /// cut. The default (empty, from [`Self::new`] / the legacy
    /// 3-tuple `From`) and an all-`None` slice keep the concat
    /// stage byte-identical; any `Some` selects the xfade stage
    /// builder/runner in `execute_native` (via
    /// `crate::export::xfade_joins_active`). The 4-tuple `From`
    /// (the extractor's current return shape) carries it verbatim.
    /// Stage `'video'` still runs under joins — `stages_run` is
    /// unchanged.
    pub xfade_joins: Vec<Option<crate::export::XfadeJoin>>,
    /// Caption burn-in carrier for stage `'video'` (T2534):
    /// `Some(plan)` writes the plan's ASS sidecar into the job temp
    /// dir (`BurnInPlan::write_ass_in`) and selects
    /// `crate::export::run_concat_stage_observed_with_burnin`
    /// inside stage `'video'` (or, with active xfade joins, the
    /// combined `run_xfade_stage_observed_with_lut_burnin` from
    /// T2551 -- selected in `execute_native`, T2561); `None` (the
    /// [`Self::new`] / `From`-tuple default) keeps the plain
    /// observed concat/xfade runners byte-identically. Unlike
    /// `'sei'` this is NOT a separate stage: `crate::export`
    /// threads burn-in through stage `'video'`
    /// (`NativeExportStages::burn_in_ass` ->
    /// `run_concat_stage_with_burnin`), so [`Self::stages_run`] and
    /// the spec §6 weights are unchanged by this carrier (the
    /// xfade precedent). The `subtitles` filter is probe-gated in
    /// `execute_native` before any stage, regardless of
    /// xfade/concat selection. App wiring follow-up
    /// (exact hunks in the T2534 report): `app.rs` `start_export`
    /// hard-reject removal plus `start_native_export` attaching
    /// `BurnInPlan::from_enabled(burn_in_captions, cues, style)`
    /// (cues from `timeline.subtitles` via
    /// `CaptionCueView::from_model`, style from the captions panel
    /// state) before `run_next_in_background_native`; until then
    /// this carrier is dormant on the app path, exactly like
    /// `sei_schedule` was before its T2382 wiring.
    pub burn_in: Option<BurnInPlan>,
    /// LUT carrier for stage `'video'` (T2548): `Some(plan)` is
    /// resolved in `execute_native` pre-stage validation through
    /// `crate::color::lut_export_filter_chain_for_path` (the
    /// preview segment builder: sanitized intensity, blank-path
    /// and filter-path escaping -- the same escaper the burn-in
    /// sidecar uses). Semantics by sanitized intensity: `0` ->
    /// `Ok(None)`, the identity no-op -- no probe, no stage
    /// change, the plain observed runners byte-identically;
    /// `>= 0.999` -> `Ok(Some("lut3d=<escaped>"))`, full strength
    /// (plain `lut3d` has no blend option); any partial value ->
    /// that builder's named
    /// `Err("partial LUT intensity requires blend path")`,
    /// surfaced here as `stage 'video': ...` before any spawn --
    /// never silently rounded to full or dropped. `None` (the
    /// [`Self::new`] / `From`-tuple default) skips validation
    /// entirely (goldens byte-identical). Unlike `'sei'` this is
    /// NOT a separate stage: LUT grading rides inside stage
    /// `'video'` (the burn-in/xfade precedent), so
    /// [`Self::stages_run`] and the spec §6 weights are unchanged
    /// by this carrier. Composition order matches preview
    /// (white balance, then LUT -- the app applies WB to the
    /// retained frame before the LUT block) and the export
    /// burn-in surgery (the `subtitles` segment is appended
    /// LAST): the runners splice `lut3d` onto the post-concat (or
    /// post-xfade) `[v]` BEFORE `subtitles` -- `[v]lut3d=...`
    /// then `[vlut]subtitles=...[vout]`, or `[v]lut3d=...[vout]`
    /// without burn-in. The `crate::export` lut+burn-in runners
    /// landed in T2551 (concat and xfade forms, observed and sync);
    /// in `execute_native` a full-strength carrier is probe-gated
    /// for `lut3d` before any spawn and then selected by resolved
    /// segment in the `'video'` arm (T2561: xfade+LUT takes the
    /// combined xfade runner) -- never a silent drop.
    /// App wiring follow-up (exact hunks in the T2548 report):
    /// `app.rs` attaches
    /// `LutPlan::new(lut_picker.selected_path.clone(),
    /// lut_picker.sanitized_intensity())` when
    /// `lut_picker.is_active()` at both native plan sites
    /// (beside `with_burn_in` / `with_sei_schedule`) before
    /// `run_next_in_background_native`; until then this carrier
    /// is dormant on the app path, exactly like `sei_schedule`
    /// was before its wiring.
    pub lut: Option<LutPlan>,
    /// Caller loudness target for stage `'loudness'` (T2723): the
    /// integrated-loudness target in LUFS for
    /// `crate::export::run_loudnorm_two_pass_stage_observed_with_target`
    /// (sanitized there into `-40..=-5` LUFS). `None` (the
    /// [`Self::new`] / `From`-tuple default) defers to the runner's
    /// [`ExportRunner::loudness_target_lufs`] and then to the legacy
    /// `-16` default in `execute_native` -- never a derived `0.0`.
    /// App wiring follow-up (exact hunks in the T2723 report):
    /// `app.rs` attaches the inspector's clamped
    /// `LoudnessProps.target_lufs` (via `inspector::clamp_target_lufs`)
    /// here at both native plan sites before
    /// `run_next_in_background_native`; until then this carrier is
    /// dormant on the app path, exactly like `sei_schedule` was
    /// before its wiring. Unlike `'sei'` this is NOT a separate
    /// stage gate: stage `'loudness'` still runs iff the runner's
    /// loudnorm toggle is on and a mixdown WAV exists
    /// ([`Self::stages_run`]), so the spec §6 weights are unchanged
    /// by this carrier (the burn-in/LUT precedent).
    pub loudness_target_lufs: Option<f64>,
    /// Caller true-peak ceiling for stage `'loudness'` (T2723), in
    /// dBTP (sanitized into `-3..=0` dBTP at apply time); `None`
    /// (the default) defers to
    /// [`ExportRunner::loudness_true_peak`] and then the legacy
    /// `-1.5` default. Same stage-gate rules as
    /// [`Self::loudness_target_lufs`]. The app wiring passes the
    /// `-1.0` dBTP normalize ceiling (`app.rs`
    /// `LOUDNESS_NORMALIZE_TP_CEILING_DBTP`).
    pub loudness_true_peak: Option<f64>,
    /// Frozen caption-track pick for this export (T3075, T3018
    /// drain-divergence follow-up): `Some(id)` is the caption
    /// track chosen at export start -- the captions panel's
    /// already-sanitized `track_filter` (`None` there = all
    /// tracks, the legacy pick) -- frozen onto the plan so a
    /// later queued drain can prefer this snapshot over the
    /// panel's then-current filter instead of re-deriving the
    /// pick from live panel state (the documented divergence:
    /// a job queued under one filter could drain under
    /// another). `None` (the [`Self::new`] / `From`-tuple
    /// default, and the sanitized result of an empty/blank
    /// pick via [`Self::with_caption_track_id`]) is the
    /// all-tracks pick. This carrier is metadata only on the
    /// queue path: it adds no stage ([`Self::stages_run`] and
    /// the spec §6 weights are unchanged, the burn-in/LUT
    /// precedent), triggers no probe, and re-picks no cues --
    /// [`BurnInPlan`] is unchanged (its cues, like the `'sei'`
    /// schedule's, are pre-picked app-side to the same frozen
    /// filter at start). Assigning this `pub` field directly
    /// expects an already-sanitized value (trimmed/capped,
    /// empty-as-`None`, the
    /// `CaptionsPanelState::sanitized_track_filter` rule);
    /// [`Self::with_caption_track_id`] applies that sanitize
    /// itself. Persistence (T3075): this plan is built at export
    /// start and never serialized (no serde derives -- the
    /// [`BurnInPlan`] / [`LutPlan`] precedent), but a `Some`
    /// value is copied onto the claimed job at claim time in
    /// [`run_next_in_background_native`] and persisted through
    /// [`ExportJobSnapshot`] (see
    /// [`ExportJob::caption_track_recorded`] for the recorded-
    /// `None` all-tracks intent, recorded at enqueue via
    /// [`ExportQueue::set_caption_track_id`]); unrecorded jobs
    /// write the pre-T3075 snapshot bytes byte-identically.
    pub caption_track_id: Option<String>,
}

/// Sanitize a caption-track pick for [`NativeExportPlan`] (T3075):
/// the same rule as the captions panel's track filter
/// (`CaptionsPanelState::set_track_filter` /
/// `sanitized_track_filter`, mirrored here because that helper is
/// panel-private): `None` stays `None`; `Some(raw)` is trimmed
/// (Unicode whitespace) and capped at
/// [`crate::captions::MAX_CAPTION_TRACK_FILTER_LEN`] chars; an
/// empty/whitespace-only result becomes `None` (all tracks).
/// Interior characters are preserved verbatim (matching stays
/// exact). Pure.
fn sanitize_caption_track_id(caption_track_id: Option<&str>) -> Option<String> {
    let raw = caption_track_id?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(
            trimmed
                .chars()
                .take(crate::captions::MAX_CAPTION_TRACK_FILTER_LEN)
                .collect(),
        )
    }
}

impl NativeExportPlan {
    /// A plan from the extractor's three outputs, verbatim (no
    /// validation here: the stage builders name invalid clips
    /// pre-spawn under their own stage prefixes).
    pub fn new(
        video_clips: Vec<crate::export::ExportClipSpec>,
        audio_clips: Vec<crate::audio_mixdown::MixdownClip>,
        duration_sec: f64,
    ) -> Self {
        Self {
            video_clips,
            audio_clips,
            duration_sec,
            sei_schedule: None,
            xfade_joins: Vec::new(),
            burn_in: None,
            lut: None,
            loudness_target_lufs: None,
            loudness_true_peak: None,
            caption_track_id: None,
        }
    }

    /// Attach the per-spec-boundary xfade joins (T2462), builder
    /// form of assigning [`Self::xfade_joins`] directly (the
    /// `with_sei_schedule` precedent). Empty/all-`None` joins keep
    /// the concat stage byte-identically (see the field docs).
    pub fn with_xfade_joins(
        mut self,
        xfade_joins: Vec<Option<crate::export::XfadeJoin>>,
    ) -> Self {
        self.xfade_joins = xfade_joins;
        self
    }

    /// Attach the stage `'sei'` schedule (T2330 M2+M3), builder form
    /// of assigning [`Self::sei_schedule`] directly (the existing
    /// `with_*` precedent on [`ExportRunner`]). `None` and empty
    /// schedules both skip the stage (see [`Self::stages_run`]).
    pub fn with_sei_schedule(
        mut self,
        sei_schedule: Option<BTreeMap<u64, crate::captions::Cc608Pair>>,
    ) -> Self {
        self.sei_schedule = sei_schedule;
        self
    }

    /// Whether stage `'sei'` runs for this plan: the schedule is
    /// present and non-empty (the stage gate; the embed fn itself
    /// errors on an empty schedule, so this predicate is what makes
    /// empty a no-op rather than a failure).
    fn sei_runs(&self) -> bool {
        self.sei_schedule.as_ref().is_some_and(|schedule| !schedule.is_empty())
    }

    /// Attach the caption burn-in carrier (T2534), builder form of
    /// assigning [`Self::burn_in`] directly (the
    /// `with_sei_schedule` precedent). `None` keeps the plain
    /// observed `'video'` runners byte-identically; `Some` burns
    /// in inside stage `'video'` (see [`Self::burn_in_runs`]).
    pub fn with_burn_in(mut self, burn_in: Option<BurnInPlan>) -> Self {
        self.burn_in = burn_in;
        self
    }

    /// Whether caption burn-in runs for this plan: the carrier is
    /// present (the stage gate; an empty cue list still writes the
    /// header-only ASS document and burns nothing visible -- the
    /// app wiring owns refusing an enabled toggle with nothing to
    /// burn, exactly like the `'sei'` empty-schedule refusal).
    /// There is no separate stage: when this runs, the `'video'`
    /// stage runs the burn-in runner instead of the plain one --
    /// the concat form, or the combined xfade form when joins are
    /// active (see [`Self::stages_run`]).
    fn burn_in_runs(&self) -> bool {
        self.burn_in.is_some()
    }

    /// Attach the LUT carrier (T2548), builder form of assigning
    /// [`Self::lut`] directly (the `with_burn_in` precedent).
    /// `None` keeps the plain observed `'video'` runners
    /// byte-identically; `Some` resolves + probe-gates in
    /// `execute_native` pre-stage validation (see
    /// [`Self::lut_runs`]).
    pub fn with_lut(mut self, lut: Option<LutPlan>) -> Self {
        self.lut = lut;
        self
    }

    /// Whether LUT validation runs for this plan: the carrier is
    /// present (the gate; the burn-in precedent). Intensity
    /// semantics are resolved inside that validation, not here:
    /// a sanitized-intensity-`0` carrier is the identity no-op
    /// (segment `Ok(None)` -- no probe, plain runners
    /// byte-identically), a partial intensity hard-fails named
    /// before any spawn, and only full strength reaches the
    /// `lut3d` probe gate. There is no separate stage:
    /// when this runs, LUT grading rides inside `'video'` (see
    /// [`Self::stages_run`]).
    fn lut_runs(&self) -> bool {
        self.lut.is_some()
    }

    /// Attach the loudness target carrier (T2723), builder form of
    /// assigning [`Self::loudness_target_lufs`] /
    /// [`Self::loudness_true_peak`] directly (the `with_lut`
    /// precedent). Each leg may independently be `None` (defer to
    /// the runner's target, then the legacy default -- see the field
    /// docs); the pair only takes effect inside stage `'loudness'`
    /// when the runner's loudnorm toggle runs it.
    pub fn with_loudness_target(
        mut self,
        loudness_target_lufs: Option<f64>,
        loudness_true_peak: Option<f64>,
    ) -> Self {
        self.loudness_target_lufs = loudness_target_lufs;
        self.loudness_true_peak = loudness_true_peak;
        self
    }

    /// Attach the frozen caption-track pick (T3075), builder form
    /// of assigning [`Self::caption_track_id`] directly (the
    /// `with_loudness_target` precedent), sanitizing the value
    /// first (see [`sanitize_caption_track_id`]: trim/cap at
    /// [`crate::captions::MAX_CAPTION_TRACK_FILTER_LEN`] chars,
    /// empty/blank/`None` -> `None`, the all-tracks pick -- so
    /// the panel's already-sanitized
    /// `sanitized_track_filter()` value passes through
    /// idempotently). Persistence half (T3075, the T2723
    /// loudness-target precedent): a `Some` value is copied onto
    /// the claimed job at claim time in
    /// [`run_next_in_background_native`] and maps through
    /// [`ExportJobSnapshot`]; the frozen all-tracks (`None`)
    /// intent is recorded at enqueue via
    /// [`ExportQueue::set_caption_track_id`] (whose recorded flag
    /// distinguishes it from a legacy unrecorded job). App wiring
    /// follow-up (STOP-report in the T3075 report): the start
    /// sites freeze the panel's sanitized filter -- here at
    /// plan build and via the queue setter at enqueue; the
    /// queued-drain site prefers the job's recorded pick over
    /// the panel's live filter (snapshot-wins; legacy unrecorded
    /// jobs -- which carry no recorded pick -- are the only
    /// fallback-to-live case). Adds no stage (see
    /// [`Self::caption_track_id`]).
    pub fn with_caption_track_id(
        mut self,
        caption_track_id: Option<String>,
    ) -> Self {
        self.caption_track_id =
            sanitize_caption_track_id(caption_track_id.as_deref());
        self
    }

    /// The stages this plan runs, in order, for a loudnorm toggle:
    /// `'stabilize'` iff some video clip requests stabilization,
    /// `'mixdown'` iff there are audio clips, `'loudness'` iff the
    /// toggle is on *and* there are audio clips to measure,
    /// `'video'` and `'mux'` always, `'sei'` iff
    /// [`Self::sei_runs`] (after `'mux'`, before `'finish'`).
    /// Caption burn-in ([`Self::burn_in_runs`]) adds no stage: it
    /// runs inside `'video'` (xfade precedent), so this list and
    /// every §6 weight row are identical with burn-in on or off.
    /// LUT grading ([`Self::lut_runs`]) likewise adds no stage:
    /// it rides inside `'video'` (lut3d before the burn-in
    /// `subtitles` segment), so this list and every §6 weight row
    /// are identical with a LUT carrier on or off. The T2723
    /// loudness target likewise adds no stage: it only retargets
    /// the `'loudness'` stage when that stage already runs. The
    /// T3075 `caption_track_id` likewise adds no stage: it is a
    /// frozen-pick carrier only (the burn-in/LUT precedent).
    fn stages_run(&self, loudness: bool) -> Vec<NativeExportStage> {
        let mut stages = Vec::with_capacity(6);
        if self
            .video_clips
            .iter()
            .any(|clip| clip.stabilization.is_some())
        {
            stages.push(NativeExportStage::Stabilize);
        }
        if !self.audio_clips.is_empty() {
            stages.push(NativeExportStage::Mixdown);
            if loudness {
                stages.push(NativeExportStage::Loudness);
            }
        }
        stages.push(NativeExportStage::Video);
        stages.push(NativeExportStage::Mux);
        if self.sei_runs() {
            stages.push(NativeExportStage::Sei);
        }
        stages
    }
}

/// Legacy extractor tuple [`NativeExportPlan::new`] consumes:
/// `(video_clips, audio_clips, duration_sec)` (see the legacy
/// `From` impl below).
pub type NativeExportPlanLegacyTuple = (
    Vec<crate::export::ExportClipSpec>,
    Vec<crate::audio_mixdown::MixdownClip>,
    f64,
);

/// Current extractor tuple (T2462) [`NativeExportPlan::new`]
/// plus joins consumes: `(video_clips, audio_clips,
/// duration_sec, xfade_joins)` (see the current `From` impl
/// below); identical to `crate::export::ExportProjectSpecs`.
pub type NativeExportPlanXfadeTuple = (
    Vec<crate::export::ExportClipSpec>,
    Vec<crate::audio_mixdown::MixdownClip>,
    f64,
    Vec<Option<crate::export::XfadeJoin>>,
);

impl From<NativeExportPlanLegacyTuple> for NativeExportPlan {
    /// The extractor's legacy `(video, audio, duration_sec)` tuple,
    /// verbatim, with empty xfade joins (cuts-only).
    fn from(
        (video_clips, audio_clips, duration_sec): NativeExportPlanLegacyTuple,
    ) -> Self {
        Self::new(video_clips, audio_clips, duration_sec)
    }
}

impl From<NativeExportPlanXfadeTuple> for NativeExportPlan {
    /// The extractor's current
    /// `(video, audio, duration_sec, xfade_joins)` tuple (T2462),
    /// verbatim — including joins parallel to the video specs.
    fn from(
        (video_clips, audio_clips, duration_sec, xfade_joins): NativeExportPlanXfadeTuple,
    ) -> Self {
        Self::new(video_clips, audio_clips, duration_sec).with_xfade_joins(xfade_joins)
    }
}

/// Claim the next queued job and run it on a background thread with
/// the native-direct pipeline for `plan`
/// (EXPORT-RUNNER-INTEGRATION-SPEC Phase 1 §12 sibling
/// `run_next_in_background_native(queue, runner, plan, settings)`):
/// the claim is synchronous (the job reads `Running{progress01: 0.0}`
/// before this returns, single-flight exactly like
/// [`run_next_in_background_with_runner`]), the worker steps the
/// §3 stages via [`ExportRunner::run_native`] with the claimed job's
/// own settings as the `settings` (output path, format and mux
/// bitrate -- the spec sketch's fourth parameter, supplied by the
/// claim as on every other runner here), observer-driven stage
/// progress (plus stage-endpoint floors) updates
/// `Running{progress01}` through [`stage_progress01`], and the
/// outcome writes back as `Done` / `Failed` (stage-named) /
/// `Cancelled` when the runner's cancel flag stopped the run
/// ([`EXPORT_CANCELLED_ERROR`] is never recorded as `Failed`). A
/// loudness degradation (or stage `'sei'` embed warnings, T2330)
/// recorded in the runner's warning slot is copied onto the job via
/// [`ExportQueue::set_warning`] (T1451) before that write-back, so
/// it survives on the terminal job. The
/// returned handle yields the claimed job's id; `None` (a job
/// already running, an empty queue, or a thread-spawn failure with
/// the claim restored to `Queued`) drops `plan` uncalled and spawns
/// no ffmpeg.
pub fn run_next_in_background_native(
    queue: Arc<Mutex<ExportQueue>>,
    runner: Arc<ExportRunner>,
    plan: NativeExportPlan,
) -> Option<JoinHandle<ExportJobId>> {
    let claimed = {
        let mut queue = lock_queue(&queue);
        queue.claim_next_single_flight()
    };
    let (id, settings) = claimed?;

    // T2723: a plan-carried loudness target is recorded on the
    // claimed job before the worker spawns (the `set_warning`
    // write-back precedent, claim-side), so the target persists in
    // the next queue snapshot / queued re-export instead of living
    // only on this transient plan. A target-less plan leaves any
    // job-recorded target untouched.
    if plan.loudness_target_lufs.is_some() || plan.loudness_true_peak.is_some() {
        let mut queue = lock_queue(&queue);
        queue.set_loudness_target(id, plan.loudness_target_lufs, plan.loudness_true_peak);
    }

    // T3075: a plan-carried single-track caption pick is likewise
    // recorded on the claimed job before the worker spawns (the
    // loudness precedent above), so it persists in the next queue
    // snapshot / queued re-export instead of living only on this
    // transient plan. A track-less plan (`None`, the all-tracks
    // pick) leaves any job-recorded pick untouched -- the frozen
    // all-tracks intent for a new job is recorded at enqueue via
    // [`ExportQueue::set_caption_track_id`], whose recorded flag
    // a `None` plan value must not clobber.
    if plan.caption_track_id.is_some() {
        let mut queue = lock_queue(&queue);
        queue.set_caption_track_id(id, plan.caption_track_id.clone());
    }

    let worker_queue = Arc::clone(&queue);
    let progress_queue = Arc::clone(&queue);
    let spawned = thread::Builder::new()
        .name("export-queue-runner".to_string())
        .spawn(move || {
            let result = runner.run_native(&settings, &plan, move |progress01: f32| {
                let mut queue = lock_queue(&progress_queue);
                let _ = queue.set_progress(id, progress01);
            });
            let warning = runner.take_warning();
            {
                let mut queue = lock_queue(&worker_queue);
                if runner.is_cancelled() {
                    queue.finish_as_cancelled(id);
                } else {
                    // Surface the runner's recorded warning (e.g.
                    // the loudness fallback / no-audio notice) on
                    // the job before the terminal write-back; a
                    // user-cancelled job keeps `Cancelled` through
                    // finish_claimed below (T1451 slot).
                    if let Some(warning) = warning {
                        queue.set_warning(id, Some(warning));
                    }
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
///
/// The single-flight guard applies here too, uniformly at the shared
/// claim this delegates through: while a job is [`JobState::Running`]
/// this returns `None` without claiming (so the queued job is neither
/// failed pre-spawn nor otherwise touched), exactly like the other
/// `run_next_in_background*` entry points.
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

    fn effect_state(
        brightness: f32,
        contrast: f32,
        saturation: f32,
        blur_px: f32,
    ) -> crate::effects::EffectState {
        crate::effects::EffectState {
            brightness,
            contrast,
            saturation,
            blur_px,
            enabled: true,
        }
    }

    /// One runner-ctx burn-in case: `(wav_path, loudnorm,
    /// outcome label)` (see the burn-in ctx test).
    type BurnInCtxCase<'a> = (Option<&'a Path>, bool, &'a str);

    /// One stage-'video' runner-selection row: `(xfade, lut,
    /// burn_in, masks, sectors, expected)`.
    type NativeVideoRunnerKindCase = (bool, bool, bool, bool, bool, NativeVideoRunnerKind);

    /// One mixed-state job lookup expectation: `(id, queue
    /// index, state)`.
    type JobLookupExpected = (ExportJobId, usize, JobState);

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
    fn cancel_all_queued_cancels_only_queued_in_mixed_states_and_counts() {
        // T2119: one job per state plus a second Queued job. The
        // per-job `cancel` would also cancel Running, so the bulk
        // helper must pre-filter to Queued -- Running (with its exact
        // progress) and every terminal job stay untouched.
        let mut queue = ExportQueue::new();
        let queued_a = queue.enqueue(settings("a.mp4"), "a");
        let running = queue.enqueue(settings("b.mp4"), "b");
        let done = queue.enqueue(settings("c.mp4"), "c");
        let failed = queue.enqueue(settings("d.mp4"), "d");
        let cancelled = queue.enqueue(settings("e.mp4"), "e");
        let queued_b = queue.enqueue(settings("f.mp4"), "f");
        queue.jobs[1].state = JobState::Running { progress01: 0.5 };
        queue.jobs[2].state = JobState::Done {
            path: PathBuf::from("c.mp4"),
        };
        queue.jobs[3].state = JobState::Failed {
            error: "encode exploded".to_string(),
        };
        queue.jobs[4].state = JobState::Cancelled;
        let order_before: Vec<ExportJobId> = queue.jobs.iter().map(|job| job.id).collect();

        assert_eq!(cancel_all_queued(&mut queue), 2, "only the two Queued jobs");
        assert_eq!(queue.get(queued_a).unwrap().state, JobState::Cancelled);
        assert_eq!(queue.get(queued_b).unwrap().state, JobState::Cancelled);
        assert_eq!(
            queue.get(running).unwrap().state,
            JobState::Running { progress01: 0.5 },
            "Running untouched, unlike per-job cancel"
        );
        assert_eq!(
            queue.get(done).unwrap().state,
            JobState::Done {
                path: PathBuf::from("c.mp4")
            }
        );
        assert_eq!(
            queue.get(failed).unwrap().state,
            JobState::Failed {
                error: "encode exploded".to_string()
            }
        );
        assert_eq!(queue.get(cancelled).unwrap().state, JobState::Cancelled);
        assert_eq!(queue.len(), 6, "bulk cancel never removes jobs");
        let order_after: Vec<ExportJobId> = queue.jobs.iter().map(|job| job.id).collect();
        assert_eq!(order_after, order_before, "queue order preserved");

        // Idempotent: nothing is Queued any more.
        assert_eq!(cancel_all_queued(&mut queue), 0);
        assert_eq!(queue.get(running).unwrap().state, JobState::Running { progress01: 0.5 });
    }

    #[test]
    fn cancel_all_queued_empty_no_queued_and_method_form() {
        // T2119: empty queue and a queue with no Queued jobs are
        // no-ops (count 0, untouched), and the method form delegates
        // to the free function.
        let mut empty = ExportQueue::new();
        assert_eq!(cancel_all_queued(&mut empty), 0);
        assert!(empty.is_empty());

        let mut no_queued = ExportQueue::new();
        let running = no_queued.enqueue(settings("a.mp4"), "a");
        let done = no_queued.enqueue(settings("b.mp4"), "b");
        no_queued.jobs[0].state = JobState::Running { progress01: 0.25 };
        no_queued.jobs[1].state = JobState::Done {
            path: PathBuf::from("b.mp4"),
        };
        let before = no_queued.clone();
        assert_eq!(cancel_all_queued(&mut no_queued), 0);
        assert_eq!(no_queued, before, "no Queued jobs: queue untouched");
        assert_eq!(
            no_queued.get(running).unwrap().state,
            JobState::Running { progress01: 0.25 }
        );
        assert_eq!(
            no_queued.get(done).unwrap().state,
            JobState::Done {
                path: PathBuf::from("b.mp4")
            }
        );

        // All-queued queue via the method form: every job counts.
        let mut all_queued = ExportQueue::new();
        let first = all_queued.enqueue(settings("a.mp4"), "a");
        let second = all_queued.enqueue(settings("b.mp4"), "b");
        assert_eq!(all_queued.cancel_all_queued(), 2);
        assert_eq!(all_queued.get(first).unwrap().state, JobState::Cancelled);
        assert_eq!(all_queued.get(second).unwrap().state, JobState::Cancelled);
        assert_eq!(all_queued.cancel_all_queued(), 0, "idempotent");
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
    fn retry_job_moves_failed_to_queued_clearing_error_and_progress() {
        let mut queue = ExportQueue::new();
        let queued_first = queue.enqueue(settings("render/first.mp4"), "First");
        let failed = queue.enqueue(settings("render/final.mp4"), "Final");
        // Simulate the run that failed: progress existed while Running,
        // then the terminal write-back replaced it with the error. The
        // job carries no separate progress/error/timestamp fields, so
        // returning to Queued (a payload-free variant) discards both;
        // the separate warning field is cleared explicitly by retry.
        queue.jobs[1].state = JobState::Running { progress01: 0.5 };
        queue.jobs[1].state = JobState::Failed {
            error: "encode exploded".to_string(),
        };
        queue.jobs[1].warning = Some("loudnorm fell back to no normalization".to_string());

        // Free-function form.
        assert!(retry_job(&mut queue, failed));
        let job = queue.get(failed).expect("retried job");
        assert_eq!(
            job.state,
            JobState::Queued,
            "the Failed error payload is discarded with the state"
        );
        assert_eq!(job.attempts, 1);
        assert_eq!(
            job.warning, None,
            "a successful retry clears the stale warning (T1451)"
        );
        assert_eq!(job_warning(&queue, failed), None);
        assert_eq!(job.label, "Final");
        assert_eq!(
            job.settings.output_path,
            PathBuf::from("render/final.mp4")
        );
        // In place: order unchanged, and the earlier queued job is
        // still first (retry is not a move-to-the-back).
        let ids: Vec<ExportJobId> = queue.jobs.iter().map(|job| job.id).collect();
        assert_eq!(ids, vec![queued_first, failed]);
        assert_eq!(queue.next_queued().map(|job| job.id), Some(queued_first));
    }

    #[test]
    fn retry_job_leaves_non_failed_and_unknown_jobs_untouched() {
        let mut queue = ExportQueue::new();
        let queued = queue.enqueue(settings("a.mp4"), "a");
        let running = queue.enqueue(settings("b.mp4"), "b");
        let done = queue.enqueue(settings("c.mp4"), "c");
        let cancelled = queue.enqueue(settings("d.mp4"), "d");
        queue.jobs[1].state = JobState::Running { progress01: 0.5 };
        queue.jobs[2].state = JobState::Done {
            path: PathBuf::from("c.mp4"),
        };
        queue.jobs[3].state = JobState::Cancelled;

        // Method form.
        for id in [queued, running, done, cancelled] {
            let before = queue.get(id).unwrap().clone();
            assert!(!queue.retry_job(id), "only Failed jobs retry: {id}");
            assert_eq!(queue.get(id).unwrap(), &before, "job {id} untouched");
        }
        // Cancelled is expressly excluded above (Failed-only retry):
        // the loop asserts it stays Cancelled with attempts still 0.
        assert_eq!(queue.get(cancelled).unwrap().state, JobState::Cancelled);
        assert_eq!(queue.get(cancelled).unwrap().attempts, 0);

        let before_len = queue.len();
        assert!(!retry_job(&mut queue, ExportJobId(999)), "unknown id");
        assert_eq!(queue.len(), before_len);
    }

    #[test]
    fn retry_job_caps_at_max_job_attempts_and_leaves_capped_job_failed() {
        let mut queue = ExportQueue::new();
        let id = queue.enqueue(settings("a.mp4"), "a");

        for expected_attempts in 1..=MAX_JOB_ATTEMPTS {
            queue.jobs[0].state = JobState::Failed {
                error: "boom".to_string(),
            };
            assert!(queue.retry_job(id), "retry {expected_attempts} is within cap");
            assert_eq!(queue.get(id).unwrap().attempts, expected_attempts);
            assert_eq!(queue.get(id).unwrap().state, JobState::Queued);
        }

        queue.jobs[0].state = JobState::Failed {
            error: "boom".to_string(),
        };
        queue.jobs[0].warning = Some("still capped".to_string());
        assert!(!queue.retry_job(id), "retry beyond MAX_JOB_ATTEMPTS refused");
        let job = queue.get(id).unwrap();
        assert_eq!(
            job.attempts, MAX_JOB_ATTEMPTS,
            "a refused retry does not increment attempts"
        );
        assert_eq!(
            job.state,
            JobState::Failed {
                error: "boom".to_string()
            },
            "a refused retry leaves the failed job (and its error) untouched"
        );
        assert_eq!(
            job.warning,
            Some("still capped".to_string()),
            "only a successful retry clears the warning (T1451)"
        );
        assert_eq!(job_warning(&queue, id), Some("still capped"));
    }

    #[test]
    fn retry_all_failed_requeues_only_retryable_failed_jobs_and_counts() {
        let mut queue = ExportQueue::new();
        let failed_retryable = queue.enqueue(settings("a.mp4"), "a");
        let failed_capped = queue.enqueue(settings("b.mp4"), "b");
        let queued = queue.enqueue(settings("c.mp4"), "c");
        let running = queue.enqueue(settings("d.mp4"), "d");
        let done = queue.enqueue(settings("e.mp4"), "e");
        let cancelled = queue.enqueue(settings("f.mp4"), "f");
        let failed_retryable_2 = queue.enqueue(settings("g.mp4"), "g");
        queue.jobs[0].state = JobState::Failed {
            error: "boom a".to_string(),
        };
        queue.jobs[1].state = JobState::Failed {
            error: "boom b".to_string(),
        };
        queue.jobs[1].attempts = MAX_JOB_ATTEMPTS;
        queue.jobs[3].state = JobState::Running { progress01: 0.5 };
        queue.jobs[4].state = JobState::Done {
            path: PathBuf::from("e.mp4"),
        };
        queue.jobs[5].state = JobState::Cancelled;
        queue.jobs[6].state = JobState::Failed {
            error: "boom g".to_string(),
        };

        // Free-function form: two retryable failures re-queue, the
        // capped failure and every non-failed job are left alone.
        assert_eq!(retry_all_failed(&mut queue), 2);
        assert_eq!(queue.get(failed_retryable).unwrap().state, JobState::Queued);
        assert_eq!(queue.get(failed_retryable).unwrap().attempts, 1);
        assert_eq!(queue.get(failed_retryable_2).unwrap().state, JobState::Queued);
        assert_eq!(queue.get(failed_retryable_2).unwrap().attempts, 1);
        assert_eq!(
            queue.get(failed_capped).unwrap().state,
            JobState::Failed {
                error: "boom b".to_string()
            },
            "capped job stays failed with its error"
        );
        assert_eq!(queue.get(failed_capped).unwrap().attempts, MAX_JOB_ATTEMPTS);
        assert_eq!(queue.get(queued).unwrap().state, JobState::Queued);
        assert_eq!(queue.get(queued).unwrap().attempts, 0);
        assert_eq!(
            queue.get(running).unwrap().state,
            JobState::Running { progress01: 0.5 }
        );
        assert_eq!(
            queue.get(done).unwrap().state,
            JobState::Done {
                path: PathBuf::from("e.mp4")
            }
        );
        assert_eq!(queue.get(cancelled).unwrap().state, JobState::Cancelled);

        // Method form: fail one retried job again; only it re-queues.
        queue.jobs[0].state = JobState::Failed {
            error: "again".to_string(),
        };
        assert_eq!(queue.retry_all_failed(), 1);
        assert_eq!(queue.get(failed_retryable).unwrap().attempts, 2);
        assert_eq!(queue.retry_all_failed(), 0, "nothing retryable left");
    }

    #[test]
    fn retry_attempts_survive_snapshot_roundtrip_and_old_snapshots_default_zero() {
        let mut queue = ExportQueue::new();
        let id = queue.enqueue(settings("a.mp4"), "a");
        queue.jobs[0].state = JobState::Failed {
            error: "boom".to_string(),
        };
        assert!(queue.retry_job(id));
        queue.jobs[0].state = JobState::Failed {
            error: "boom again".to_string(),
        };

        let restored = queue_from_json(&queue_to_json(&queue)).expect("snapshot loads");
        assert_eq!(restored.get(id).unwrap().attempts, 1);
        assert_eq!(
            restored.get(id).unwrap().state,
            JobState::Failed {
                error: "boom again".to_string()
            }
        );

        // Pre-T1294 snapshot shape (no `attempts` key) still loads,
        // with the retry count defaulting to 0 (snapshot stays v1).
        let old = "{\"version\":1,\"next_id\":2,\"jobs\":[{\"id\":1,\"label\":\"a\",\
             \"settings\":{\"output_path\":\"a.mp4\",\"width\":1920,\"height\":1080,\
             \"fps\":30.0,\"video_bitrate_kbps\":5000,\"audio_bitrate_kbps\":192,\
             \"format\":\"mp4\"},\"state\":{\"Failed\":{\"error\":\"boom\"}}}]}";
        let restored = queue_from_json(old).expect("old snapshot loads");
        assert_eq!(restored.get(ExportJobId(1)).unwrap().attempts, 0);
        assert_eq!(
            restored.get(ExportJobId(1)).unwrap().warning, None,
            "pre-warning snapshots also load warning as None (T1451)"
        );
    }

    #[test]
    fn set_warning_and_job_warning_cover_any_existing_job_and_unknown_ids() {
        // T1451: a fresh job carries no warning.
        let fresh = ExportJob::new(ExportJobId(7), settings("fresh.mp4"), "Fresh");
        assert_eq!(fresh.warning, None, "ExportJob::new defaults warning to None");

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
            error: "boom".to_string(),
        };
        queue.jobs[4].state = JobState::Cancelled;

        assert_eq!(job_warning(&queue, queued), None);
        assert_eq!(queue.job_warning(queued), None);

        // Free-function form on a queued job; state is unchanged.
        assert!(set_warning(
            &mut queue,
            queued,
            Some("loudnorm fell back to no normalization".to_string())
        ));
        assert_eq!(
            job_warning(&queue, queued),
            Some("loudnorm fell back to no normalization")
        );
        assert_eq!(
            queue.job_warning(queued),
            Some("loudnorm fell back to no normalization")
        );
        assert_eq!(
            queue.get(queued).unwrap().warning,
            Some("loudnorm fell back to no normalization".to_string())
        );
        assert_eq!(queue.get(queued).unwrap().state, JobState::Queued);

        // Method form replaces, then clears with None.
        assert!(queue.set_warning(queued, Some("replaced notice".to_string())));
        assert_eq!(job_warning(&queue, queued), Some("replaced notice"));
        assert!(queue.set_warning(queued, None));
        assert_eq!(job_warning(&queue, queued), None);
        assert_eq!(queue.get(queued).unwrap().warning, None);

        // Warnings surface on Done jobs, but any existing job accepts
        // one (the only refusal is an unknown id).
        for id in [running, done, failed, cancelled] {
            let notice = format!("notice for job {id}");
            assert!(set_warning(&mut queue, id, Some(notice.clone())), "job {id}");
            assert_eq!(job_warning(&queue, id), Some(notice.as_str()), "job {id}");
            assert_eq!(queue.get(id).unwrap().warning, Some(notice), "job {id}");
        }
        assert_eq!(
            queue.get(done).unwrap().state,
            JobState::Done {
                path: PathBuf::from("c.mp4")
            },
            "setting a warning never changes state"
        );

        // Unknown ids refuse both set and clear, and read as None.
        assert!(!set_warning(&mut queue, ExportJobId(999), Some("x".to_string())));
        assert!(!set_warning(&mut queue, ExportJobId(999), None));
        assert_eq!(job_warning(&queue, ExportJobId(999)), None);
        assert_eq!(queue.job_warning(ExportJobId(999)), None);
        assert!(queue.get(ExportJobId(999)).is_none());
    }

    #[test]
    fn warning_survives_snapshot_roundtrip_and_old_snapshots_without_warning_load_none() {
        // T1451 roundtrip: the warning rides the snapshot DTO both
        // ways (directly and through queue JSON), alongside Done.
        let mut queue = ExportQueue::new();
        let done = queue.enqueue(settings("a.mp4"), "a");
        let queued = queue.enqueue(settings("b.mp4"), "b");
        queue.jobs[0].state = JobState::Done {
            path: PathBuf::from("a.mp4"),
        };
        assert!(set_warning(
            &mut queue,
            done,
            Some("loudnorm unavailable without a mixdown; exported unnormalized".to_string())
        ));

        let snapshot = ExportJobSnapshot::from_job(queue.get(done).unwrap());
        assert_eq!(
            snapshot.warning,
            Some("loudnorm unavailable without a mixdown; exported unnormalized".to_string())
        );
        assert_eq!(
            snapshot.to_job().expect("snapshot converts back").warning,
            Some("loudnorm unavailable without a mixdown; exported unnormalized".to_string())
        );

        let json = queue_to_json(&queue);
        assert!(json.contains("loudnorm unavailable"), "{json}");
        let restored = queue_from_json(&json).expect("snapshot loads");
        assert_eq!(
            job_warning(&restored, done),
            Some("loudnorm unavailable without a mixdown; exported unnormalized")
        );
        assert_eq!(
            restored.get(done).unwrap().warning,
            Some("loudnorm unavailable without a mixdown; exported unnormalized".to_string())
        );
        assert_eq!(
            restored.get(done).unwrap().state,
            JobState::Done {
                path: PathBuf::from("a.mp4")
            }
        );
        assert_eq!(job_warning(&restored, queued), None);

        // Pre-T1451 snapshot shape (post-T1294: `attempts` present,
        // no `warning` key) still loads, with warning defaulting to
        // None -- pinned directly on the DTO via serde_json and
        // through the full queue envelope (snapshot stays v1).
        let old_job = "{\"id\":1,\"label\":\"a\",\"attempts\":2,\
             \"settings\":{\"output_path\":\"a.mp4\",\"width\":1920,\"height\":1080,\
             \"fps\":30.0,\"video_bitrate_kbps\":5000,\"audio_bitrate_kbps\":192,\
             \"format\":\"mp4\"},\"state\":{\"Done\":{\"path\":\"a.mp4\"}}}";
        let snapshot: ExportJobSnapshot =
            serde_json::from_str(old_job).expect("pre-warning snapshot job loads");
        assert_eq!(snapshot.attempts, 2);
        assert_eq!(snapshot.warning, None);
        assert_eq!(
            snapshot.to_job().expect("old snapshot job converts").warning,
            None
        );

        let old = format!("{{\"version\":1,\"next_id\":2,\"jobs\":[{old_job}]}}");
        let restored = queue_from_json(&old).expect("old snapshot loads");
        let job = restored.get(ExportJobId(1)).unwrap();
        assert_eq!(job.attempts, 2);
        assert_eq!(job.warning, None, "missing warning key loads as None");
        assert_eq!(job_warning(&restored, ExportJobId(1)), None);
        assert_eq!(
            job.state,
            JobState::Done {
                path: PathBuf::from("a.mp4")
            }
        );
    }

    #[test]
    fn loudness_target_survives_snapshot_roundtrip_and_none_is_omitted_and_defaults() {
        // T2723 roundtrip (the T1451 warning precedent): a job with
        // a target carries both fields through the DTO and the queue
        // envelope; a target-less job's keys are omitted from the
        // JSON entirely; pre-T2723 snapshots (no keys) load as None.
        let mut queue = ExportQueue::new();
        let targeted = queue.enqueue(settings("a.mp4"), "a");
        let plain = queue.enqueue(settings("b.mp4"), "b");
        assert_eq!(queue.get(targeted).unwrap().loudness_target_lufs, None);
        assert_eq!(queue.get(targeted).unwrap().loudness_true_peak, None);
        assert_eq!(
            queue.job_loudness_target(targeted),
            Some((None, None)),
            "existing target-less job reads (None, None)"
        );
        assert_eq!(queue.job_loudness_target(ExportJobId(999)), None);

        assert!(queue.set_loudness_target(targeted, Some(-14.0), Some(-1.0)));
        assert!(set_loudness_target(
            &mut queue,
            targeted,
            Some(-14.0),
            Some(-1.0)
        ));
        assert_eq!(
            job_loudness_target(&queue, targeted),
            Some((Some(-14.0), Some(-1.0)))
        );
        assert!(!queue.set_loudness_target(
            ExportJobId(999),
            Some(-14.0),
            Some(-1.0)
        ));

        let snapshot = ExportJobSnapshot::from_job(queue.get(targeted).unwrap());
        assert_eq!(snapshot.loudness_target_lufs, Some(-14.0));
        assert_eq!(snapshot.loudness_true_peak, Some(-1.0));
        let back = snapshot.to_job().expect("snapshot converts back");
        assert_eq!(back.loudness_target_lufs, Some(-14.0));
        assert_eq!(back.loudness_true_peak, Some(-1.0));

        let json = queue_to_json(&queue);
        assert_eq!(
            json.matches("loudness_target_lufs").count(),
            1,
            "only the targeted job carries the key:\n{json}"
        );
        assert_eq!(json.matches("loudness_true_peak").count(), 1, "{json}");
        let restored = queue_from_json(&json).expect("snapshot loads");
        assert_eq!(
            job_loudness_target(&restored, targeted),
            Some((Some(-14.0), Some(-1.0)))
        );
        assert_eq!(
            job_loudness_target(&restored, plain),
            Some((None, None)),
            "target-less job restores as (None, None)"
        );

        // Pre-T2723 shape: strip the keys, still loads (snapshot
        // stays v1), both legs None.
        let mut old_value: serde_json::Value =
            serde_json::from_str(&json).expect("queue_to_json emits valid JSON");
        for job in old_value["jobs"].as_array_mut().expect("jobs array") {
            let object = job.as_object_mut().expect("job object");
            object.remove("loudness_target_lufs");
            object.remove("loudness_true_peak");
        }
        let old_json = old_value.to_string();
        assert!(!old_json.contains("loudness_target_lufs"), "{old_json}");
        let restored = queue_from_json(&old_json).expect("old snapshot loads");
        assert_eq!(
            job_loudness_target(&restored, targeted),
            Some((None, None)),
            "missing loudness keys load as None"
        );
        // And re-serializing the restored (all-None) queue omits the
        // keys again -- the pre-T2723 bytes.
        let rewritten = queue_to_json(&restored);
        assert!(!rewritten.contains("loudness_target_lufs"), "{rewritten}");
        assert!(!rewritten.contains("loudness_true_peak"), "{rewritten}");

        // Clearing restores (None, None) on an existing job; a retry
        // preserves a recorded target (it is re-export intent, cf.
        // the warning semantics in `retry_job`).
        assert!(queue.set_loudness_target(targeted, Some(-14.0), Some(-1.0)));
        queue.jobs[0].state = JobState::Failed {
            error: "boom".to_string(),
        };
        assert!(queue.retry_job(targeted));
        assert_eq!(
            job_loudness_target(&queue, targeted),
            Some((Some(-14.0), Some(-1.0))),
            "retry preserves the target"
        );
        assert!(queue.set_loudness_target(targeted, None, None));
        assert_eq!(job_loudness_target(&queue, targeted), Some((None, None)));
    }

    #[test]
    fn caption_track_pick_survives_snapshot_roundtrip_and_unrecorded_is_omitted_and_defaults() {
        // T3075 roundtrip (the T2723 loudness precedent): a recorded
        // single-track pick and a recorded all-tracks pick both
        // carry through the DTO and the queue envelope (the
        // recorded flag is what distinguishes the frozen
        // all-tracks job from a legacy unrecorded one); an
        // unrecorded job's keys are omitted from the JSON
        // entirely; pre-T3075 snapshots (no keys) load unrecorded.
        let mut queue = ExportQueue::new();
        let tracked = queue.enqueue(settings("a.mp4"), "a");
        let all_tracks = queue.enqueue(settings("b.mp4"), "b");
        let plain = queue.enqueue(settings("c.mp4"), "c");
        for id in [tracked, all_tracks, plain] {
            assert_eq!(queue.get(id).unwrap().caption_track_id, None);
            assert!(!queue.get(id).unwrap().caption_track_recorded);
            assert_eq!(
                queue.job_caption_track_pick(id),
                None,
                "no recorded pick reads as the outer None"
            );
        }
        assert_eq!(queue.job_caption_track_pick(ExportJobId(999)), None);

        // Setter sanitize: trim; a blank pick records all-tracks.
        assert!(queue.set_caption_track_id(tracked, Some("  es  ".to_string())));
        assert!(set_caption_track_id(
            &mut queue,
            all_tracks,
            Some("   ".to_string())
        ));
        assert!(!queue.set_caption_track_id(
            ExportJobId(999),
            Some("es".to_string())
        ));
        assert_eq!(
            job_caption_track_pick(&queue, tracked),
            Some(Some("es".to_string()))
        );
        assert_eq!(
            job_caption_track_pick(&queue, all_tracks),
            Some(None),
            "recorded blank pick is the frozen all-tracks intent"
        );
        assert_eq!(job_caption_track_pick(&queue, plain), None);

        let snapshot = ExportJobSnapshot::from_job(queue.get(tracked).unwrap());
        assert_eq!(snapshot.caption_track_id, Some("es".to_string()));
        assert!(snapshot.caption_track_recorded);
        let back = snapshot.to_job().expect("snapshot converts back");
        assert_eq!(back.caption_track_id, Some("es".to_string()));
        assert!(back.caption_track_recorded);
        // Restore-side sanitize backstop: a hand-edited snapshot's
        // pick is trimmed on load (the recorded flag verbatim).
        let mut edited = snapshot.clone();
        edited.caption_track_id = Some("  fr ".to_string());
        assert_eq!(
            edited.to_job().expect("edited snapshot loads").caption_track_id,
            Some("fr".to_string())
        );

        let json = queue_to_json(&queue);
        assert_eq!(
            json.matches("caption_track_id").count(),
            1,
            "only the single-track job carries the id key:\n{json}"
        );
        assert_eq!(
            json.matches("caption_track_recorded").count(),
            2,
            "both recorded jobs carry the flag (incl. all-tracks):\n{json}"
        );
        let restored = queue_from_json(&json).expect("snapshot loads");
        assert_eq!(
            job_caption_track_pick(&restored, tracked),
            Some(Some("es".to_string()))
        );
        assert_eq!(
            job_caption_track_pick(&restored, all_tracks),
            Some(None),
            "recorded all-tracks survives the roundtrip distinctly"
        );
        assert_eq!(
            job_caption_track_pick(&restored, plain),
            None,
            "unrecorded job restores unrecorded (legacy live fallback)"
        );

        // Pre-T3075 shape: strip the keys, still loads (snapshot
        // stays v1), both jobs unrecorded.
        let mut old_value: serde_json::Value =
            serde_json::from_str(&json).expect("queue_to_json emits valid JSON");
        for job in old_value["jobs"].as_array_mut().expect("jobs array") {
            let object = job.as_object_mut().expect("job object");
            object.remove("caption_track_id");
            object.remove("caption_track_recorded");
        }
        let old_json = old_value.to_string();
        assert!(!old_json.contains("caption_track_id"), "{old_json}");
        let restored = queue_from_json(&old_json).expect("old snapshot loads");
        assert_eq!(
            job_caption_track_pick(&restored, tracked),
            None,
            "missing caption keys load unrecorded"
        );
        assert!(!restored.get(tracked).unwrap().caption_track_recorded);
        // And re-serializing the restored (all-unrecorded) queue
        // omits the keys again -- the pre-T3075 bytes.
        let rewritten = queue_to_json(&restored);
        assert!(!rewritten.contains("caption_track_id"), "{rewritten}");
        assert!(!rewritten.contains("caption_track_recorded"), "{rewritten}");

        // A retry preserves a recorded pick (it is re-export
        // intent, cf. the loudness semantics in `retry_job`).
        queue.jobs[0].state = JobState::Failed {
            error: "boom".to_string(),
        };
        assert!(queue.retry_job(tracked));
        assert_eq!(
            job_caption_track_pick(&queue, tracked),
            Some(Some("es".to_string())),
            "retry preserves the pick"
        );

        // Replacing with None re-records as all-tracks (there is
        // no un-record form), and the setter caps hit the shared
        // sanitize core.
        assert!(queue.set_caption_track_id(tracked, None));
        assert_eq!(job_caption_track_pick(&queue, tracked), Some(None));
        assert!(set_caption_track_id(
            &mut queue,
            plain,
            Some("é".repeat(100))
        ));
        let capped = queue.get(plain).unwrap().caption_track_id.clone().expect("capped id");
        assert_eq!(
            capped.chars().count(),
            crate::captions::MAX_CAPTION_TRACK_FILTER_LEN
        );
    }

    #[test]
    fn warning_survives_snapshot_roundtrip_and_old_snapshots_default_none() {
        let mut queue = ExportQueue::new();
        let id = enqueue_checked(
            &mut queue,
            ExportJob::new(ExportJobId(1), settings("a.mp4"), "a"),
        )
        .expect("job enqueues");
        assert!(queue.set_warning(
            id,
            Some("stage 'video': fallback notice".to_string())
        ));

        let json = queue_to_json(&queue);
        let restored = queue_from_json(&json).expect("snapshot loads");
        assert_eq!(
            restored.get(id).unwrap().warning,
            Some("stage 'video': fallback notice".to_string())
        );
        assert_eq!(
            job_warning(&restored, id),
            Some("stage 'video': fallback notice")
        );

        // Pre-warning snapshot shape (no `warning` key) still loads,
        // with the warning defaulting to None (snapshot stays v1).
        let mut old_value: serde_json::Value =
            serde_json::from_str(&json).expect("queue_to_json emits valid JSON");
        let jobs = old_value["jobs"].as_array_mut().expect("jobs array");
        let old_job = jobs
            .first_mut()
            .expect("one job")
            .as_object_mut()
            .expect("job object");
        assert!(
            old_job.remove("warning").is_some(),
            "serialized snapshot carries warning"
        );
        let restored =
            queue_from_json(&old_value.to_string()).expect("old snapshot loads");
        let job = restored.get(id).unwrap();
        assert_eq!(job.warning, None, "missing warning key loads as None");
        assert_eq!(job_warning(&restored, id), None);
        assert_eq!(job.label, "a");
        assert_eq!(job.state, JobState::Queued);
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
    fn has_running_job_and_running_job_id_find_first_running_job() {
        let mut queue = ExportQueue::new();
        assert!(!has_running_job(&queue));
        assert_eq!(running_job_id(&queue), None);
        assert!(!queue.has_running_job());
        assert_eq!(queue.running_job_id(), None);

        let queued = queue.enqueue(settings("a.mp4"), "a");
        let running = queue.enqueue(settings("b.mp4"), "b");
        let done = queue.enqueue(settings("c.mp4"), "c");
        queue.jobs[1].state = JobState::Running { progress01: 0.6 };
        queue.jobs[2].state = JobState::Done {
            path: PathBuf::from("c.mp4"),
        };

        assert!(has_running_job(&queue));
        assert_eq!(running_job_id(&queue), Some(running));
        assert!(queue.has_running_job());
        assert_eq!(queue.running_job_id(), Some(running));
        let _ = queued;
        let _ = done;

        assert!(queue.cancel(running));
        assert!(!has_running_job(&queue), "cancelled job no longer runs");
        assert_eq!(running_job_id(&queue), None);
    }

    #[test]
    fn run_next_refuses_second_claim_while_first_is_running_then_claims_after() {
        // Single-flight (T973): a real claim in flight blocks every
        // further claim; once it finishes, claiming resumes as before.
        let mut queue = ExportQueue::new();
        let first = queue.enqueue(settings("render/first.mp4"), "First");
        let second = queue.enqueue(settings("render/second.mp4"), "Second");
        let queue = shared(queue);

        let (release_tx, release_rx) = mpsc::channel::<()>();
        let handle = run_next_in_background(Arc::clone(&queue), move |settings| {
            let _ = release_rx.recv();
            Ok(settings.output_path.clone())
        })
        .expect("first job claimed");
        assert_eq!(state_of(&queue, first), JobState::Running { progress01: 0.0 });
        assert_eq!(running_job_id(&lock(&queue)), Some(first));
        assert!(has_running_job(&lock(&queue)));

        // Second call while the first is Running: refuses, runner
        // dropped uncalled, and nothing changes state.
        let called = Arc::new(AtomicBool::new(false));
        let called_by_runner = Arc::clone(&called);
        let refused = run_next_in_background(Arc::clone(&queue), move |_settings| {
            called_by_runner.store(true, Ordering::SeqCst);
            Err("must not run".to_string())
        });
        assert!(refused.is_none(), "single-flight: no second claim while running");
        assert!(!called.load(Ordering::SeqCst), "refused runner dropped uncalled");
        assert_eq!(state_of(&queue, first), JobState::Running { progress01: 0.0 });
        assert_eq!(state_of(&queue, second), JobState::Queued);

        release_tx.send(()).expect("runner is waiting");
        assert_eq!(handle.join().expect("runner thread"), first);
        assert_eq!(
            state_of(&queue, first),
            JobState::Done {
                path: PathBuf::from("render/first.mp4")
            }
        );
        assert!(!has_running_job(&lock(&queue)));

        // No running job anymore: claims as before.
        let handle = run_next_in_background(Arc::clone(&queue), |settings| {
            Ok(settings.output_path.clone())
        })
        .expect("second job claimed once nothing is running");
        assert_eq!(handle.join().expect("runner thread"), second);
        assert_eq!(
            state_of(&queue, second),
            JobState::Done {
                path: PathBuf::from("render/second.mp4")
            }
        );
    }

    #[test]
    fn run_next_with_runner_and_default_refuse_while_a_job_is_running() {
        // A pre-existing Running job (as after a claim whose thread is
        // still encoding) refuses both the real-runner and default
        // entry points without touching the queued job.
        let mut queue = ExportQueue::new();
        let running = queue.enqueue(settings("render/running.mp4"), "Running");
        let queued = queue.enqueue(settings("render/queued.mp4"), "Queued");
        queue.jobs[0].state = JobState::Running { progress01: 0.5 };
        let queue = shared(queue);
        assert_eq!(running_job_id(&lock(&queue)), Some(running));
        assert!(has_running_job(&lock(&queue)));

        let provider_called = Arc::new(AtomicBool::new(false));
        let provider_calls = Arc::clone(&provider_called);
        let runner = Arc::new(ExportRunner::new(ExportRunnerConfig::new(2, 1.0)));
        let refused = run_next_in_background_with_runner(
            Arc::clone(&queue),
            runner,
            move |_index: u64| -> Result<Vec<u8>, String> {
                provider_calls.store(true, Ordering::SeqCst);
                Ok(Vec::new())
            },
        );
        assert!(refused.is_none(), "with_runner must refuse while running");
        assert!(!provider_called.load(Ordering::SeqCst), "provider dropped uncalled");
        assert_eq!(
            state_of(&queue, running),
            JobState::Running { progress01: 0.5 }
        );
        assert_eq!(state_of(&queue, queued), JobState::Queued);

        // The default (no-provider) path shares the claim guard: it
        // must refuse rather than claim-and-fail the queued job.
        let refused_default = run_next_in_background_default(Arc::clone(&queue));
        assert!(
            refused_default.is_none(),
            "default runner must refuse while running"
        );
        assert_eq!(
            state_of(&queue, running),
            JobState::Running { progress01: 0.5 }
        );
        assert_eq!(
            state_of(&queue, queued),
            JobState::Queued,
            "refused default call must not fail the queued job pre-spawn"
        );
    }

    #[test]
    fn output_path_in_use_matches_only_queued_and_running_jobs() {
        let mut queue = ExportQueue::new();
        queue.enqueue(settings("render/queued.mp4"), "queued");
        queue.enqueue(settings("render/running.mp4"), "running");
        queue.enqueue(settings("render/done.mp4"), "done");
        queue.enqueue(settings("render/failed.mp4"), "failed");
        queue.enqueue(settings("render/cancelled.mp4"), "cancelled");
        queue.jobs[1].state = JobState::Running { progress01: 0.5 };
        queue.jobs[2].state = JobState::Done {
            path: PathBuf::from("render/done.mp4"),
        };
        queue.jobs[3].state = JobState::Failed {
            error: "boom".to_string(),
        };
        queue.jobs[4].state = JobState::Cancelled;

        assert!(output_path_in_use(&queue, "render/queued.mp4", None));
        assert!(output_path_in_use(&queue, "render/running.mp4", None));
        // Terminal jobs never block a path (T919).
        assert!(!output_path_in_use(&queue, "render/done.mp4", None), "Done does not block");
        assert!(!output_path_in_use(&queue, "render/failed.mp4", None), "Failed does not block");
        assert!(
            !output_path_in_use(&queue, "render/cancelled.mp4", None),
            "Cancelled does not block"
        );
        assert!(!output_path_in_use(&queue, "render/missing.mp4", None));
        // Exact string equality: a different spelling is a different path.
        assert!(!output_path_in_use(&queue, "render/QUEUED.mp4", None));

        // Method form agrees with the free function.
        assert!(queue.output_path_in_use("render/running.mp4", None));
        assert!(!queue.output_path_in_use("render/done.mp4", None));
    }

    #[test]
    fn output_path_in_use_excluding_ignores_only_that_job() {
        let mut queue = ExportQueue::new();
        let only = queue.enqueue(settings("render/shared.mp4"), "only");
        assert!(output_path_in_use(&queue, "render/shared.mp4", None));
        assert!(
            !output_path_in_use(&queue, "render/shared.mp4", Some(only)),
            "excluding self finds nothing"
        );
        assert!(
            output_path_in_use(&queue, "render/shared.mp4", Some(ExportJobId(999))),
            "an unknown excluding id excludes nothing"
        );

        // With a second job on the same path, excluding either one
        // still matches the other, whichever state it is in.
        let other = queue.enqueue(settings("render/shared.mp4"), "other");
        queue.jobs[0].state = JobState::Running { progress01: 0.25 };
        assert!(
            output_path_in_use(&queue, "render/shared.mp4", Some(only)),
            "the queued other job still matches"
        );
        assert!(
            output_path_in_use(&queue, "render/shared.mp4", Some(other)),
            "the running other job still matches"
        );
    }

    #[test]
    fn enqueue_checked_rejects_paths_already_queued_or_running() {
        let mut queue = ExportQueue::new();
        let first = enqueue_checked(
            &mut queue,
            ExportJob::new(ExportJobId(1), settings("render/final.mp4"), "Final"),
        )
        .expect("first use of the path is accepted");
        assert_eq!(first, ExportJobId(1));
        assert_eq!(queue.len(), 1);
        assert_eq!(queue.get(first).expect("first job").state, JobState::Queued);

        let err = enqueue_checked(
            &mut queue,
            ExportJob::new(ExportJobId(2), settings("render/final.mp4"), "Dupe"),
        )
        .expect_err("a queued path must be rejected");
        assert_eq!(err, "output path already queued/running: render/final.mp4");
        assert_eq!(queue.len(), 1, "rejection pushes nothing");

        // A different path is accepted (method form).
        let teaser = queue
            .enqueue_checked(ExportJob::new(
                ExportJobId(2),
                settings("render/teaser.mp4"),
                "Teaser",
            ))
            .expect("a different path is accepted");
        assert_eq!(teaser, ExportJobId(2));
        assert_eq!(queue.len(), 2);

        // A running job blocks its path the same way.
        queue.jobs[1].state = JobState::Running { progress01: 0.5 };
        let err = enqueue_checked(
            &mut queue,
            ExportJob::new(ExportJobId(3), settings("render/teaser.mp4"), "Dupe running"),
        )
        .expect_err("a running path must be rejected");
        assert_eq!(err, "output path already queued/running: render/teaser.mp4");
        assert_eq!(queue.len(), 2, "rejection pushes nothing");
        assert_eq!(
            queue.get(first).unwrap().state,
            JobState::Queued,
            "rejection changes no existing job"
        );
    }

    #[test]
    fn enqueue_checked_allows_a_path_once_its_job_is_terminal() {
        // Done: the finished render's path is reusable (T919).
        let mut queue = ExportQueue::new();
        enqueue_checked(
            &mut queue,
            ExportJob::new(ExportJobId(1), settings("render/final.mp4"), "Final"),
        )
        .expect("first use accepted");
        queue.jobs[0].state = JobState::Done {
            path: PathBuf::from("render/final.mp4"),
        };
        let rerun = enqueue_checked(
            &mut queue,
            ExportJob::new(ExportJobId(2), settings("render/final.mp4"), "Re-render"),
        )
        .expect("Done does not block its path");
        assert_eq!(rerun, ExportJobId(2));
        assert_eq!(queue.get(rerun).unwrap().state, JobState::Queued);

        // Failed does not block either.
        let mut queue = ExportQueue::new();
        enqueue_checked(
            &mut queue,
            ExportJob::new(ExportJobId(1), settings("render/final.mp4"), "Final"),
        )
        .expect("first use accepted");
        queue.jobs[0].state = JobState::Failed {
            error: "boom".to_string(),
        };
        let retry = enqueue_checked(
            &mut queue,
            ExportJob::new(ExportJobId(2), settings("render/final.mp4"), "Retry"),
        )
        .expect("Failed does not block its path");
        assert_eq!(queue.get(retry).unwrap().state, JobState::Queued);

        // Cancelled does not block either.
        let mut queue = ExportQueue::new();
        enqueue_checked(
            &mut queue,
            ExportJob::new(ExportJobId(1), settings("render/final.mp4"), "Final"),
        )
        .expect("first use accepted");
        queue.jobs[0].state = JobState::Cancelled;
        let retry = enqueue_checked(
            &mut queue,
            ExportJob::new(ExportJobId(2), settings("render/final.mp4"), "Retry"),
        )
        .expect("Cancelled does not block its path");
        assert_eq!(queue.get(retry).unwrap().state, JobState::Queued);
    }

    #[test]
    fn enqueue_checked_reallocates_zero_or_duplicate_job_ids() {
        let mut queue = ExportQueue::new();
        let first = enqueue_checked(
            &mut queue,
            ExportJob::new(ExportJobId(0), settings("a.mp4"), "a"),
        )
        .expect("zero placeholder id accepted");
        assert_eq!(first, ExportJobId(1), "ExportJobId(0) is replaced by an allocated id");

        let second = enqueue_checked(
            &mut queue,
            ExportJob::new(ExportJobId(0), settings("b.mp4"), "b"),
        )
        .expect("second zero placeholder accepted");
        assert_eq!(second, ExportJobId(2));

        let third = enqueue_checked(
            &mut queue,
            ExportJob::new(ExportJobId(1), settings("c.mp4"), "c"),
        )
        .expect("duplicate id accepted with a fresh id");
        assert_eq!(third, ExportJobId(3), "an id already present is reallocated");
        assert_eq!(queue.len(), 3);

        // An explicit unused id is kept verbatim.
        let kept = enqueue_checked(
            &mut queue,
            ExportJob::new(ExportJobId(42), settings("d.mp4"), "d"),
        )
        .expect("explicit unused id accepted");
        assert_eq!(kept, ExportJobId(42));
        assert!(queue.get(kept).is_some());
    }

    #[test]
    fn claim_skips_queued_job_colliding_with_running_and_picks_next() {
        // Claim-side second defense (T919): while render/shared.mp4 is
        // running, the queued job for the same output is skipped (left
        // Queued) and the next queued job is claimed instead. The
        // picker is exercised directly here; the public runners layer
        // queue-wide single-flight (T973) over it, which the
        // run_next_* tests above cover.
        let mut queue = ExportQueue::new();
        let running = queue.enqueue(settings("render/shared.mp4"), "Running");
        let colliding = queue.enqueue(settings("render/shared.mp4"), "Colliding");
        let next = queue.enqueue(settings("render/other.mp4"), "Next");
        queue.jobs[0].state = JobState::Running { progress01: 0.5 };

        let (claimed_id, claimed_settings) =
            queue.claim_next_queued().expect("next non-colliding job claimed");
        assert_eq!(claimed_id, next);
        assert_eq!(claimed_settings.output_path, PathBuf::from("render/other.mp4"));
        assert_eq!(
            queue.get(running).unwrap().state,
            JobState::Running { progress01: 0.5 },
            "running job untouched"
        );
        assert_eq!(
            queue.get(colliding).unwrap().state,
            JobState::Queued,
            "colliding job left queued, in place"
        );
        assert_eq!(
            queue.get(next).unwrap().state,
            JobState::Running { progress01: 0.0 },
            "picked job is now running"
        );

        // With only the colliding job left queued, nothing is claimable.
        assert!(
            queue.claim_next_queued().is_none(),
            "sole queued job still collides with the running shared output"
        );
        assert_eq!(queue.get(colliding).unwrap().state, JobState::Queued);

        // Once the running jobs finish, the skipped job is claimable
        // again (fairness: bypassed, never dropped or reordered).
        queue.jobs[0].state = JobState::Done {
            path: PathBuf::from("render/shared.mp4"),
        };
        queue.jobs[2].state = JobState::Done {
            path: PathBuf::from("render/other.mp4"),
        };
        let (claimed_id, _) = queue
            .claim_next_queued()
            .expect("skipped job claimable once the running jobs finished");
        assert_eq!(claimed_id, colliding);
        assert_eq!(
            queue.get(colliding).unwrap().state,
            JobState::Running { progress01: 0.0 }
        );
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
    fn editor_core_ctx_with_effects_contains_exact_video_filter_chain() {
        let s = settings("render/final.mp4");
        let effects = [
            effect_state(25.0, 20.0, -30.0, 4.0),
            effect_state(0.0, 0.0, 50.0, 0.0),
        ];
        let ctx = editor_core_ctx_for_settings_with_effects(
            &s,
            Some(Path::new("mix down.wav")),
            48,
            &effects,
        );
        // Singleton string value: the exact joined chain (one key, one
        // string -- no array, no second key spelling).
        assert_eq!(
            ctx["videoFilter"],
            serde_json::json!(
                "eq=brightness=0.25:contrast=1.2:saturation=0.7,gblur=sigma=4,eq=saturation=1.5"
            )
        );
        assert_eq!(
            ctx["videoFilter"].as_str(),
            Some("eq=brightness=0.25:contrast=1.2:saturation=0.7,gblur=sigma=4,eq=saturation=1.5")
        );
        // Every other key is exactly the old builder's output.
        let mut expected = editor_core_ctx_for_settings(&s, Some(Path::new("mix down.wav")), 48);
        expected["videoFilter"] = ctx["videoFilter"].clone();
        assert_eq!(ctx, expected);
    }

    #[test]
    fn editor_core_ctx_with_empty_or_inert_effects_matches_old_builder() {
        let s = settings("render/final.mp4");
        let baseline = editor_core_ctx_for_settings(&s, Some(Path::new("mix.wav")), 48);
        assert!(
            baseline.get("videoFilter").is_none(),
            "old builder must stay key-free: {baseline}"
        );
        let mut disabled = effect_state(25.0, 20.0, -30.0, 4.0);
        disabled.enabled = false;
        let cases: Vec<Vec<crate::effects::EffectState>> = vec![
            Vec::new(),
            vec![crate::effects::EffectState::default()],
            vec![effect_state(0.0, 0.0, 0.0, 0.0)],
            vec![disabled.clone()],
            vec![disabled, crate::effects::EffectState::default()],
        ];
        for effects in &cases {
            let ctx = editor_core_ctx_for_settings_with_effects(
                &s,
                Some(Path::new("mix.wav")),
                48,
                effects,
            );
            assert!(
                ctx.get("videoFilter").is_none(),
                "inert effects must not add the key: {ctx}"
            );
            assert_eq!(ctx, baseline, "empty/inert effects: {effects:?}");
        }
    }

    #[test]
    fn editor_core_ctx_format_mirrors_settings_format() {
        // T1059: the ctx `format` is `settings.format.as_str()`, not a
        // hardcoded "mp4". MP4 settings keep the pre-T1059 ctx exactly
        // (byte-identical Value); MKV settings carry "mkv" instead.
        let mp4 = settings("render/final.mp4");
        let ctx = editor_core_ctx_for_settings(&mp4, None, 48);
        assert_eq!(
            ctx,
            serde_json::json!({
                "settings": {
                    "codec": "h264",
                    "format": "mp4",
                    "hdr": "none",
                    "colorDepth": 8,
                    "quality": 80,
                    "encodeMode": "balanced",
                    "audioSettings": { "format": "aac", "bitrate": 192 },
                },
                "outputPath": "render/final.mp4",
                "width": 1920,
                "height": 1080,
                "frameRate": 30.0,
                "totalFrames": 48,
                "audioWavPath": null,
            }),
            "default MP4 ctx must stay byte-identical to the pre-T1059 hardcoded ctx"
        );

        let mut mkv = settings("render/final.mkv");
        mkv.format = ExportFormat::Mkv;
        let ctx = editor_core_ctx_for_settings(&mkv, None, 48);
        assert_eq!(ctx["settings"]["format"], serde_json::json!("mkv"));
        assert_eq!(ctx["outputPath"], serde_json::json!("render/final.mkv"));
        // Everything except format/outputPath is the MP4 ctx unchanged.
        let mut expected = editor_core_ctx_for_settings(&mp4, None, 48);
        expected["settings"]["format"] = serde_json::json!("mkv");
        expected["outputPath"] = serde_json::json!("render/final.mkv");
        assert_eq!(ctx, expected);
        // The effects-aware variant (empty effects) mirrors it identically.
        assert_eq!(editor_core_ctx_for_settings_with_effects(&mkv, None, 48, &[]), ctx);
    }

    #[test]
    fn with_caption_burn_in_adds_exact_keys_and_preserves_ctx() {
        // T1314 roundtrip: exactly the two strict keys editor-core
        // (T1264) reads are added, everything else (including a
        // videoFilter chain) is preserved verbatim.
        let s = settings("render/final.mp4");
        let effects = [effect_state(25.0, 20.0, -30.0, 4.0)];
        let ctx = editor_core_ctx_for_settings_with_effects(
            &s,
            Some(Path::new("mix.wav")),
            48,
            &effects,
        );
        let sidecar = Path::new("render/captions.ass");
        let burned = with_caption_burn_in(ctx.clone(), sidecar).expect("burn-in ctx builds");

        assert_eq!(burned["captionBurnIn"], serde_json::json!(true));
        assert_eq!(
            burned["captionSidecarPath"],
            serde_json::json!(sidecar.display().to_string())
        );
        let mut expected = ctx.clone();
        expected["captionBurnIn"] = serde_json::json!(true);
        expected["captionSidecarPath"] = serde_json::json!(sidecar.display().to_string());
        assert_eq!(burned, expected);
        assert!(burned["videoFilter"].is_string(), "effects chain preserved: {burned}");

        // Clone semantics: the caller's original ctx is untouched (the
        // helper took an owned clone) and gained neither key.
        assert!(ctx.get("captionBurnIn").is_none(), "original mutated: {ctx}");
        assert!(ctx.get("captionSidecarPath").is_none(), "original mutated: {ctx}");

        // Threading end to end: editor-core accepts the ctx and burns
        // the sidecar in (subtitles filter last on the -vf, no mux, no
        // extra -i input for the sidecar), while effect chain survives
        // ahead of it.
        let args = editor_core::export_args::build_args(&burned)
            .expect("editor-core accepts burn-in ctx");
        let joined = args.join(" ");
        assert!(
            joined.contains(",subtitles='") && joined.contains("captions.ass'"),
            "{joined}"
        );
        assert!(!args.iter().any(|arg| arg == "mov_text"), "{joined}");
        let sidecar_display = sidecar.display().to_string();
        assert!(
            !args.iter().any(|arg| arg == &sidecar_display),
            "burn-in must not add a sidecar -i input: {joined}"
        );

        // Pre-existing values for the two keys are overwritten, not kept.
        let mut off = ctx.clone();
        off["captionBurnIn"] = serde_json::json!(false);
        off["captionSidecarPath"] = serde_json::json!("old/captions.srt");
        assert_eq!(
            with_caption_burn_in(off, sidecar).expect("overwrite builds"),
            expected
        );
    }

    #[test]
    fn with_caption_burn_in_rejects_editor_core_mirror_set_and_non_objects() {
        // T1314: the reject set mirrors editor-core's burn-in
        // validation (`subtitles_filter_arg` + the sidecar parser's
        // blank-is-absent rule): empty/blank, a single quote, a control
        // character, or "://" -- every Err names ctx.captionSidecarPath.
        let ctx = editor_core_ctx_for_settings(&settings("render/final.mp4"), None, 48);
        let snapshot = ctx.clone();
        for path in [
            "",
            "   ",
            "/tmp/cap'test/captions.ass",
            "/tmp/captions\n.ass",
            "/tmp/captions\t.ass",
            "/tmp/captions\r.ass",
            "https://example.com/captions.ass",
        ] {
            let err = with_caption_burn_in(ctx.clone(), Path::new(path))
                .expect_err("unrepresentable burn-in path must be rejected");
            assert!(err.contains("ctx.captionSidecarPath"), "path={path:?}: {err}");
        }
        // The blank case additionally names ctx.captionBurnIn, matching
        // editor-core's "requires" error for burn-in without a sidecar.
        let err = with_caption_burn_in(ctx.clone(), Path::new("   "))
            .expect_err("blank sidecar must be rejected");
        assert!(err.contains("ctx.captionBurnIn"), "{err}");
        assert!(err.contains("non-blank"), "{err}");
        // Rejections leave the caller's ctx untouched (clone semantics).
        assert_eq!(ctx, snapshot);

        // A non-object ctx has no keys to insert into: named Err.
        for value in [
            serde_json::Value::Null,
            serde_json::json!(true),
            serde_json::json!(42),
            serde_json::json!("ctx"),
            serde_json::json!([]),
        ] {
            let err = with_caption_burn_in(value.clone(), Path::new("render/captions.ass"))
                .expect_err("non-object ctx must be rejected");
            assert!(err.contains("must be a JSON object"), "ctx={value}: {err}");
            assert!(err.contains("captionBurnIn"), "ctx={value}: {err}");
            assert!(err.contains("captionSidecarPath"), "ctx={value}: {err}");
        }
    }

    #[test]
    fn without_caption_burn_in_restores_original_ctx_equality() {
        // T1314: removing the burn-in keys restores the exact ctx the
        // settings builder produced, idempotently; the input handed to
        // `without_...` is itself left untouched (clone semantics).
        let ctx = editor_core_ctx_for_settings(&settings("render/final.mp4"), None, 48);
        let burned = with_caption_burn_in(ctx.clone(), Path::new("render/captions.ass"))
            .expect("burn-in ctx builds");
        let burned_snapshot = burned.clone();

        assert_eq!(without_caption_burn_in(burned.clone()), ctx);
        assert_eq!(
            burned, burned_snapshot,
            "without_ must not mutate its input copy"
        );
        // Idempotent: a ctx carrying neither key comes back unchanged.
        assert_eq!(without_caption_burn_in(ctx.clone()), ctx);
        // Original ctx still untouched after the roundtrip.
        assert!(ctx.get("captionBurnIn").is_none());
        assert!(ctx.get("captionSidecarPath").is_none());

        // Each key is removed independently when present alone, and
        // every other key is preserved.
        let mut only_sidecar = ctx.clone();
        only_sidecar["captionSidecarPath"] = serde_json::json!("render/captions.srt");
        assert_eq!(without_caption_burn_in(only_sidecar), ctx);
        let mut only_burn_in = ctx.clone();
        only_burn_in["captionBurnIn"] = serde_json::json!(false);
        assert_eq!(without_caption_burn_in(only_burn_in), ctx);

        // Non-object ctxs pass through unchanged (nothing to remove).
        assert_eq!(
            without_caption_burn_in(serde_json::json!(42)),
            serde_json::json!(42)
        );
        assert_eq!(
            without_caption_burn_in(serde_json::json!([])),
            serde_json::json!([])
        );
    }

    fn loudnorm_stats() -> editor_core::audio_probe::LoudnormStats {
        // Distinct value per field (the editor-core measured fixture,
        // export_args.rs), so any field swap in the JSON mapping or
        // the `-af` template changes the expected strings below.
        editor_core::audio_probe::LoudnormStats {
            input_i: -21.25,
            input_tp: -4.5,
            input_lra: 8.75,
            input_thresh: -31.5,
            target_offset: 5.25,
        }
    }

    #[test]
    fn with_loudnorm_measured_inserts_exact_json_object_numbers() {
        // T1481: exactly the five camelCase numeric keys editor-core
        // reads, mapped field-for-field from `LoudnormStats`
        // (`input_i -> inputI` etc.); every base key is unchanged
        // and no `loudnorm` bool key appears.
        let ctx = editor_core_ctx_for_settings(&settings("render/final.mp4"), None, 48);
        let measured_ctx =
            with_loudnorm_measured(ctx.clone(), &loudnorm_stats()).expect("measured ctx builds");
        assert_eq!(
            measured_ctx["loudnormMeasured"],
            serde_json::json!({
                "inputI": -21.25,
                "inputTp": -4.5,
                "inputLra": 8.75,
                "inputThresh": -31.5,
                "targetOffset": 5.25,
            })
        );
        for key in ["inputI", "inputTp", "inputLra", "inputThresh", "targetOffset"] {
            assert!(
                measured_ctx["loudnormMeasured"][key].is_number(),
                "{key} must be a JSON number: {measured_ctx}"
            );
        }
        let mut expected = ctx.clone();
        expected["loudnormMeasured"] = serde_json::json!({
            "inputI": -21.25,
            "inputTp": -4.5,
            "inputLra": 8.75,
            "inputThresh": -31.5,
            "targetOffset": 5.25,
        });
        assert_eq!(measured_ctx, expected);
        assert!(measured_ctx.get("loudnorm").is_none(), "{measured_ctx}");
        // Clone semantics: the caller's original ctx is untouched.
        assert!(ctx.get("loudnormMeasured").is_none(), "original mutated: {ctx}");
        // A pre-existing `loudnormMeasured` object is overwritten.
        let mut stale = measured_ctx.clone();
        stale["loudnormMeasured"] = serde_json::json!({"inputI": 0});
        assert_eq!(
            with_loudnorm_measured(stale, &loudnorm_stats()).expect("overwrite builds"),
            measured_ctx
        );
    }

    #[test]
    fn with_loudnorm_measured_removes_loudnorm_key_mutual_exclusion() {
        // T1481/T1452: measured alone, NO `loudnorm` bool key -- a
        // pre-set `"loudnorm": true` (the single-pass request that
        // editor-core rejects alongside a measured object) is
        // removed, whatever else the ctx carries is preserved.
        let mut ctx = editor_core_ctx_for_settings(&settings("render/final.mp4"), None, 48);
        ctx["loudnorm"] = serde_json::json!(true);
        let measured_ctx =
            with_loudnorm_measured(ctx, &loudnorm_stats()).expect("measured ctx builds");
        assert!(measured_ctx.get("loudnorm").is_none(), "{measured_ctx}");
        assert!(measured_ctx["loudnormMeasured"].is_object(), "{measured_ctx}");
        let mut expected =
            editor_core_ctx_for_settings(&settings("render/final.mp4"), None, 48);
        expected["loudnormMeasured"] = serde_json::json!({
            "inputI": -21.25,
            "inputTp": -4.5,
            "inputLra": 8.75,
            "inputThresh": -31.5,
            "targetOffset": 5.25,
        });
        assert_eq!(measured_ctx, expected);
    }

    #[test]
    fn without_loudnorm_measured_roundtrip_restores_ctx() {
        // T1481: adding then removing the measured key restores the
        // exact base ctx, idempotently; only `loudnormMeasured` is
        // removed (a `loudnorm` key on the input is left alone),
        // and the input handed to `without_...` is itself untouched.
        let ctx = editor_core_ctx_for_settings(&settings("render/final.mp4"), None, 48);
        let measured_ctx =
            with_loudnorm_measured(ctx.clone(), &loudnorm_stats()).expect("measured ctx builds");
        let measured_snapshot = measured_ctx.clone();
        assert_eq!(without_loudnorm_measured(measured_ctx.clone()), ctx);
        assert_eq!(
            measured_ctx, measured_snapshot,
            "without_ must not mutate its input copy"
        );
        // Idempotent: a ctx carrying no measured key comes back unchanged.
        assert_eq!(without_loudnorm_measured(ctx.clone()), ctx);
        // Only the measured key is removed: any other key survives.
        let mut both = measured_ctx.clone();
        both["loudnorm"] = serde_json::json!(false);
        let mut expected = ctx.clone();
        expected["loudnorm"] = serde_json::json!(false);
        assert_eq!(without_loudnorm_measured(both), expected);
        // Non-object ctxs pass through unchanged (nothing to remove).
        assert_eq!(
            without_loudnorm_measured(serde_json::json!(42)),
            serde_json::json!(42)
        );
        assert_eq!(
            without_loudnorm_measured(serde_json::json!([])),
            serde_json::json!([])
        );
    }

    #[test]
    fn loudnorm_measured_ctx_accepted_by_editor_core_build_args() {
        // T1481/T1452 downstream proof (T1393 wav-injection pattern,
        // as in `editor_core_ctx_for_job_mkv_loudnorm_builds_at_ctx_level`):
        // editor-core accepts measured-alone and emits the measured
        // `-af` chain, byte-identical to its own measured fixture.
        let ctx = editor_core_ctx_for_settings(&settings("render/final.mp4"), None, 48);
        let measured_ctx =
            with_loudnorm_measured(ctx, &loudnorm_stats()).expect("measured ctx builds");
        let mut builder_ctx = measured_ctx;
        builder_ctx["audioWavPath"] = serde_json::json!("mix.wav");
        let args = editor_core::export_args::build_args(&builder_ctx)
            .expect("editor-core accepts measured-alone ctx");
        let pair = |flag: &str, value: &str| {
            args.windows(2).any(|w| w[0] == flag && w[1] == value)
        };
        assert!(
            pair(
                "-af",
                "loudnorm=I=-16:TP=-1.5:LRA=11:measured_I=-21.25:measured_TP=-4.5:\
                 measured_LRA=8.75:measured_thresh=-31.5:offset=5.25:linear=true"
            ),
            "{}",
            args.join(" ")
        );
    }

    #[test]
    fn with_loudnorm_measured_rejects_non_finite_and_non_object_ctx() {
        // T1481: a non-finite stat in any field is an `Err` naming
        // that field (JSON key and `LoudnormStats` source field);
        // a non-object ctx is an `Err` naming `ctx.loudnormMeasured`.
        let ctx = editor_core_ctx_for_settings(&settings("render/final.mp4"), None, 48);
        let mut nan_i = loudnorm_stats();
        nan_i.input_i = f64::NAN;
        let mut inf_tp = loudnorm_stats();
        inf_tp.input_tp = f64::INFINITY;
        let mut neg_inf_lra = loudnorm_stats();
        neg_inf_lra.input_lra = f64::NEG_INFINITY;
        let mut nan_thresh = loudnorm_stats();
        nan_thresh.input_thresh = f64::NAN;
        let mut inf_offset = loudnorm_stats();
        inf_offset.target_offset = f64::INFINITY;
        for (stats, json_key, rust_field) in [
            (nan_i, "inputI", "input_i"),
            (inf_tp, "inputTp", "input_tp"),
            (neg_inf_lra, "inputLra", "input_lra"),
            (nan_thresh, "inputThresh", "input_thresh"),
            (inf_offset, "targetOffset", "target_offset"),
        ] {
            let err = with_loudnorm_measured(ctx.clone(), &stats)
                .expect_err("non-finite measured field must be rejected");
            assert!(
                err.contains(&format!("ctx.loudnormMeasured.{json_key}")),
                "{json_key}: {err}"
            );
            assert!(err.contains(rust_field), "{rust_field}: {err}");
            assert!(err.contains("finite"), "{err}");
        }
        for value in [
            serde_json::Value::Null,
            serde_json::json!(true),
            serde_json::json!(42),
            serde_json::json!("ctx"),
            serde_json::json!([]),
        ] {
            let err = with_loudnorm_measured(value.clone(), &loudnorm_stats())
                .expect_err("non-object ctx must be rejected");
            assert!(err.contains("must be a JSON object"), "ctx={value}: {err}");
            assert!(err.contains("loudnormMeasured"), "ctx={value}: {err}");
        }
    }

    #[test]
    fn editor_core_ctx_for_job_defaults_match_base_ctx() {
        // T1393: no prefs -> the ctx is byte-identical to the
        // no-effects base (`editor_core_ctx_for_settings` with
        // `wav_path = None`, `total_frames = 0`, the only base this
        // prefs-only signature can build).
        let s = settings("render/final.mp4");
        let base = editor_core_ctx_for_settings(&s, None, 0);
        let ctx = editor_core_ctx_for_job(&s, None, false).expect("default job ctx builds");
        assert_eq!(ctx, base);
        assert_eq!(
            serde_json::to_string(&ctx).expect("ctx serializes"),
            serde_json::to_string(&base).expect("base serializes"),
            "default job ctx must be byte-identical to the base ctx"
        );
        assert!(ctx.get("loudnorm").is_none(), "no loudnorm key: {ctx}");
        assert!(ctx.get("captionBurnIn").is_none(), "{ctx}");
        assert!(ctx.get("captionSidecarPath").is_none(), "{ctx}");
        assert!(
            ctx.get("videoFilter").is_none(),
            "job ctx base is the no-effects entry: {ctx}"
        );
    }

    #[test]
    fn editor_core_ctx_for_job_loudnorm_only_adds_strict_bool_key() {
        // T1393/T1374: loudnorm alone inserts exactly the strict-bool
        // `true` key; every base key is unchanged and no caption
        // keys appear.
        let s = settings("render/final.mp4");
        let base = editor_core_ctx_for_settings(&s, None, 0);
        let ctx =
            editor_core_ctx_for_job(&s, None, true).expect("loudnorm job ctx builds");
        assert_eq!(ctx["loudnorm"], serde_json::json!(true));
        assert_eq!(ctx["loudnorm"].as_bool(), Some(true));
        let mut expected = base.clone();
        expected["loudnorm"] = serde_json::json!(true);
        assert_eq!(ctx, expected);
        assert!(ctx.get("captionBurnIn").is_none(), "{ctx}");
        assert!(ctx.get("captionSidecarPath").is_none(), "{ctx}");
    }

    #[test]
    fn editor_core_ctx_for_job_burn_in_only_adds_t1314_keys() {
        // T1393/T1314: burn-in alone adds exactly the two burn-in
        // keys (asserted the T1314 way); every base key is unchanged
        // and no loudnorm key appears.
        let s = settings("render/final.mp4");
        let base = editor_core_ctx_for_settings(&s, None, 0);
        let sidecar = Path::new("render/captions.ass");
        let ctx = editor_core_ctx_for_job(&s, Some(sidecar), false)
            .expect("burn-in job ctx builds");
        assert_eq!(ctx["captionBurnIn"], serde_json::json!(true));
        assert_eq!(
            ctx["captionSidecarPath"],
            serde_json::json!(sidecar.display().to_string())
        );
        let mut expected = base.clone();
        expected["captionBurnIn"] = serde_json::json!(true);
        expected["captionSidecarPath"] = serde_json::json!(sidecar.display().to_string());
        assert_eq!(ctx, expected);
        assert!(ctx.get("loudnorm").is_none(), "{ctx}");
    }

    #[test]
    fn editor_core_ctx_for_job_both_prefs_compose() {
        // T1393: both prefs together -- loudnorm key plus the two
        // T1314 burn-in keys on the untouched base.
        let s = settings("render/final.mp4");
        let base = editor_core_ctx_for_settings(&s, None, 0);
        let sidecar = Path::new("render/captions.ass");
        let ctx = editor_core_ctx_for_job(&s, Some(sidecar), true)
            .expect("both-prefs job ctx builds");
        assert_eq!(ctx["loudnorm"], serde_json::json!(true));
        assert_eq!(ctx["loudnorm"].as_bool(), Some(true));
        assert_eq!(ctx["captionBurnIn"], serde_json::json!(true));
        assert_eq!(
            ctx["captionSidecarPath"],
            serde_json::json!(sidecar.display().to_string())
        );
        let mut expected = base.clone();
        expected["loudnorm"] = serde_json::json!(true);
        expected["captionBurnIn"] = serde_json::json!(true);
        expected["captionSidecarPath"] = serde_json::json!(sidecar.display().to_string());
        assert_eq!(ctx, expected);
    }

    #[test]
    fn editor_core_ctx_for_job_burn_in_bad_path_propagates_err() {
        // T1393/T1314: an unrepresentable burn-in path fails the
        // whole composition with `with_caption_burn_in`'s Err (loudnorm
        // on or off) -- never a ctx with a mangled/absent sidecar.
        let s = settings("render/final.mp4");
        for loudnorm in [false, true] {
            for path in ["   ", "/tmp/cap'test/captions.ass"] {
                let err = editor_core_ctx_for_job(&s, Some(Path::new(path)), loudnorm)
                    .expect_err("bad burn-in path must propagate");
                assert!(
                    err.contains("ctx.captionSidecarPath"),
                    "loudnorm={loudnorm} path={path:?}: {err}"
                );
            }
        }
    }

    #[test]
    fn editor_core_ctx_for_job_mkv_loudnorm_builds_at_ctx_level() {
        // T1393/T1374: mkv + loudnorm is allowed at ctx level -- the
        // ctx builds with the strict-bool key; loudnorm's segment
        // rejection (and its mixdown-WAV requirement) are
        // builder-side verdicts in `build_args`, not ctx-level ones.
        let mut mkv = settings("render/final.mkv");
        mkv.format = ExportFormat::Mkv;
        let ctx = editor_core_ctx_for_job(&mkv, None, true)
            .expect("mkv + loudnorm must build a ctx");
        assert_eq!(ctx["settings"]["format"], serde_json::json!("mkv"));
        assert_eq!(ctx["outputPath"], serde_json::json!("render/final.mkv"));
        assert_eq!(ctx["loudnorm"], serde_json::json!(true));

        // Downstream proof (with the WAV the builder requires for
        // loudnorm voiced): editor-core accepts mkv + loudnorm
        // whole-file and emits the `-af` pair ahead of the mkv tail.
        let mut builder_ctx = ctx.clone();
        builder_ctx["audioWavPath"] = serde_json::json!("mix.wav");
        let args = editor_core::export_args::build_args(&builder_ctx)
            .expect("editor-core accepts mkv + loudnorm whole-file");
        let pair = |flag: &str, value: &str| {
            args.windows(2).any(|w| w[0] == flag && w[1] == value)
        };
        assert!(
            pair("-af", "loudnorm=I=-16:TP=-1.5:LRA=11:linear=true"),
            "{}",
            args.join(" ")
        );
        assert!(pair("-f", "matroska"), "{}", args.join(" "));
    }

    #[test]
    fn editor_core_args_accept_mkv_whole_file() {
        // T1129 verdict, flipped from the T1059 pin: editor-core
        // `export_args::build_args` now ACCEPTS "mkv" whole-file,
        // emitting `-f matroska` explicitly with no MP4-only
        // `-movflags +faststart` tail, so a queued MKV job encodes
        // instead of failing pre-spawn.
        let mut mkv = settings("render/final.mkv");
        mkv.format = ExportFormat::Mkv;
        let args = build_editor_core_ffmpeg_args(&mkv, None, 48)
            .expect("editor-core must accept mkv whole-file");
        let a: Vec<String> = args.iter().map(|arg| arg.to_string_lossy().into_owned()).collect();
        assert!(
            a.windows(2).any(|w| w[0] == "-f" && w[1] == "matroska"),
            "{}",
            a.join(" ")
        );
        assert!(!a.iter().any(|arg| arg == "+faststart"), "{}", a.join(" "));
        // MP4 settings are unaffected and still build.
        assert!(build_editor_core_ffmpeg_args(&settings("render/final.mp4"), None, 48).is_ok());

        // Segment mode + mkv is still rejected by editor-core. The
        // ctx helper builds whole-file ctxs only (no `segment` key),
        // so a segment object is injected directly into its ctx and
        // fed to editor-core's builder.
        let mut segment_ctx = editor_core_ctx_for_settings(&mkv, None, 48);
        segment_ctx["segment"] = serde_json::json!({
            "index": 0, "startFrame": 0, "endFrame": 48,
        });
        let err = editor_core::export_args::build_args(&segment_ctx)
            .expect_err("editor-core must reject segment + mkv");
        assert!(err.contains("unsupported container 'mkv' yet"), "{err}");
        assert!(err.contains("segment mode supports only mp4"), "{err}");
        assert!(err.contains("whole-file only"), "{err}");

        // Caption sidecar + mkv is likewise rejected (the helper never
        // sets `captionSidecarPath`, so it is injected directly too).
        let mut sidecar_ctx = editor_core_ctx_for_settings(&mkv, None, 48);
        sidecar_ctx["captionSidecarPath"] = serde_json::json!("render/captions.srt");
        let err = editor_core::export_args::build_args(&sidecar_ctx)
            .expect_err("editor-core must reject mkv + caption sidecar");
        assert!(err.contains("unsupported captionSidecarPath for mkv yet"), "{err}");
        assert!(err.contains("caption sidecar requires mp4"), "{err}");
    }

    #[test]
    fn editor_core_args_with_effects_append_chain_after_pinned_scale() {
        let s = settings("render/final.mp4");
        let baseline =
            build_editor_core_ffmpeg_args(&s, None, 48).expect("baseline editor-core args");
        let effects = [
            effect_state(25.0, 20.0, -30.0, 4.0),
            effect_state(0.0, 0.0, 50.0, 0.0),
        ];
        let args = build_editor_core_ffmpeg_args_with_effects(&s, None, 48, &effects)
            .expect("effects editor-core args");
        let a: Vec<String> = args.iter().map(|arg| arg.to_string_lossy().into_owned()).collect();
        let expected_vf = "scale=out_color_matrix=bt709:out_range=tv,eq=brightness=0.25:contrast=1.2:saturation=0.7,gblur=sigma=4,eq=saturation=1.5";
        assert!(
            a.windows(2).any(|w| w[0] == "-vf" && w[1] == expected_vf),
            "{}",
            a.join(" ")
        );
        assert_eq!(a.iter().filter(|arg| arg.as_str() == "-vf").count(), 1);
        // Only the `-vf` value differs from the no-effects argv.
        assert_eq!(args.len(), baseline.len());
        for (got, expected) in args.iter().zip(baseline.iter()) {
            if expected.to_str() == Some("scale=out_color_matrix=bt709:out_range=tv") {
                assert_eq!(got.to_str(), Some(expected_vf));
            } else {
                assert_eq!(got, expected);
            }
        }
        // Empty effects spawn exactly the baseline argv.
        assert_eq!(
            build_editor_core_ffmpeg_args_with_effects(&s, None, 48, &[]).expect("empty effects"),
            baseline
        );
    }

    #[test]
    fn runner_effects_default_empty_setter_and_builder_store() {
        // Per chosen design (T846): effects live on ExportRunner, not
        // ExportRunnerConfig (config literals exist in export_dialog.rs
        // and below, and must keep compiling unchanged).
        let config = ExportRunnerConfig::new(2, 1.0);
        let mut runner = ExportRunner::new(config.clone());
        assert!(runner.effects().is_empty(), "default runner has no effects");
        assert_eq!(runner.config(), &config);

        let effects = vec![effect_state(25.0, 20.0, -30.0, 4.0)];
        runner.set_effects(effects.clone());
        assert_eq!(runner.effects(), effects.as_slice());

        let built = ExportRunner::new(config.clone()).with_effects(effects.clone());
        assert_eq!(built.effects(), effects.as_slice());
        assert_eq!(built.config(), &config);

        // Re-setting replaces (and empty clears back to the default argv).
        let mut runner = ExportRunner::new(config).with_effects(effects);
        runner.set_effects(Vec::new());
        assert!(runner.effects().is_empty());
    }

    #[test]
    fn runner_loudnorm_default_false_setter_and_builder_store() {
        // T1455, effects precedent: loudnorm lives on ExportRunner as
        // a private field, not on ExportRunnerConfig (whose literals
        // in export_dialog.rs keep compiling unchanged).
        let config = ExportRunnerConfig::new(2, 1.0);
        let mut runner = ExportRunner::new(config.clone());
        assert!(!runner.loudnorm(), "default runner has loudnorm off");
        assert_eq!(runner.config(), &config);

        runner.set_loudnorm(true);
        assert!(runner.loudnorm());
        runner.set_loudnorm(false);
        assert!(!runner.loudnorm(), "re-setting replaces");

        let built = ExportRunner::new(config.clone()).with_loudnorm(true);
        assert!(built.loudnorm());
        assert_eq!(built.config(), &config);
        assert!(built.effects().is_empty(), "loudnorm builder leaves effects alone");

        // The two builders compose (both are plain field setters).
        let both = ExportRunner::new(config)
            .with_effects(vec![effect_state(25.0, 0.0, 0.0, 0.0)])
            .with_loudnorm(true);
        assert!(both.loudnorm());
        assert_eq!(both.effects().len(), 1);
    }

    #[test]
    fn runner_ctx_for_loudnorm_off_matches_pre_loudnorm_ctx() {
        // T1455: a default runner's ctx is identical to the ctx
        // execute() built before loudnorm existed -- the effects-aware
        // ctx over the runner's wav/total_frames -- with no loudnorm
        // (and no caption burn-in) key.
        let s = settings("render/final.mp4");
        let config = ExportRunnerConfig {
            ffmpeg_program: OsString::from("ffmpeg"),
            wav_path: Some(PathBuf::from("mix.wav")),
            duration_sec: 1.0,
            total_frames: 48,
        };
        let effects = vec![effect_state(25.0, 20.0, -30.0, 4.0)];
        let runner = ExportRunner::new(config.clone()).with_effects(effects.clone());
        let ctx = runner.runner_ctx_for(&s).expect("default runner ctx builds");
        let expected = editor_core_ctx_for_settings_with_effects(
            &s,
            config.wav_path.as_deref(),
            config.total_frames,
            &effects,
        );
        assert_eq!(ctx, expected);
        assert!(ctx.get("loudnorm").is_none(), "loudnorm off inserts no key: {ctx}");
        assert!(ctx.get("captionBurnIn").is_none(), "{ctx}");
        assert!(ctx.get("captionSidecarPath").is_none(), "{ctx}");
    }

    #[test]
    fn runner_ctx_for_with_loudnorm_adds_only_the_loudnorm_key() {
        // T1455: with_loudnorm(true) adds exactly `"loudnorm": true`
        // to the pre-existing runner ctx -- wav/totalFrames/videoFilter
        // preserved -- and editor-core's builder then emits the
        // single-pass `-af loudnorm=...` pair ahead of `-c:a`.
        let s = settings("render/final.mp4");
        let config = ExportRunnerConfig {
            ffmpeg_program: OsString::from("ffmpeg"),
            wav_path: Some(PathBuf::from("mix.wav")),
            duration_sec: 1.0,
            total_frames: 48,
        };
        let effects = vec![effect_state(25.0, 20.0, -30.0, 4.0)];
        let base = ExportRunner::new(config.clone()).with_effects(effects.clone());
        let loud = base.clone().with_loudnorm(true);
        let ctx = loud.runner_ctx_for(&s).expect("loudnorm runner ctx builds");
        let mut expected = base.runner_ctx_for(&s).expect("base runner ctx builds");
        expected["loudnorm"] = serde_json::json!(true);
        assert_eq!(ctx, expected);
        assert_eq!(ctx["loudnorm"], serde_json::json!(true));
        assert_eq!(ctx["audioWavPath"], serde_json::json!("mix.wav"));
        assert_eq!(ctx["totalFrames"], serde_json::json!(48));
        assert!(ctx["videoFilter"].is_string(), "effects chain preserved: {ctx}");

        // Downstream proof: the ctx builds an argv carrying the
        // single-pass loudnorm filter (wav present, as required).
        let args = build_editor_core_ffmpeg_args_for_ctx(&ctx)
            .expect("editor-core accepts loudnorm runner ctx");
        let a: Vec<String> = args.iter().map(|arg| arg.to_string_lossy().into_owned()).collect();
        assert!(
            a.windows(2).any(|w| w[0] == "-af" && w[1] == "loudnorm=I=-16:TP=-1.5:LRA=11:linear=true"),
            "{}",
            a.join(" ")
        );
    }

    #[test]
    fn runner_ctx_for_loudnorm_without_wav_rejects_at_build_args() {
        // T1455: the ctx composition itself never rejects loudnorm --
        // the WAV requirement is editor-core build_args' verdict, and
        // it surfaces (wrapped, via the existing `?` propagation)
        // when the runner builds its argv.
        let s = settings("render/final.mp4");
        let runner = ExportRunner::new(ExportRunnerConfig::new(48, 1.0)).with_loudnorm(true);
        let ctx = runner
            .runner_ctx_for(&s)
            .expect("loudnorm ctx builds even without a WAV");
        assert_eq!(ctx["loudnorm"], serde_json::json!(true));
        assert_eq!(ctx["audioWavPath"], serde_json::Value::Null);
        let err = build_editor_core_ffmpeg_args_for_ctx(&ctx)
            .expect_err("loudnorm without a WAV must be rejected at build_args");
        assert!(err.contains("ctx.loudnorm"), "{err}");
        assert!(err.contains("ctx.audioWavPath"), "{err}");
        assert!(
            err.starts_with("editor-core export_args rejected export settings: "),
            "{err}"
        );
    }

    #[test]
    fn runner_burn_in_ass_default_none_setter_and_builder_store() {
        // T1518, loudnorm (T1455) precedent: burn-in lives on
        // ExportRunner as a private field, not on
        // ExportRunnerConfig (whose literals in export_dialog.rs
        // keep compiling unchanged).
        let config = ExportRunnerConfig::new(2, 1.0);
        let mut runner = ExportRunner::new(config.clone());
        assert_eq!(runner.burn_in_ass(), None, "default runner has no burn-in");
        assert_eq!(runner.config(), &config);

        let sidecar = PathBuf::from("render/captions.ass");
        runner.set_burn_in_ass(Some(sidecar.clone()));
        assert_eq!(runner.burn_in_ass(), Some(sidecar.as_path()));
        assert_eq!(
            runner.burn_in_ass(),
            Some(Path::new("render/captions.ass"))
        );
        runner.set_burn_in_ass(None);
        assert_eq!(runner.burn_in_ass(), None, "re-setting replaces/clears");

        let built =
            ExportRunner::new(config.clone()).with_burn_in_ass(Some(sidecar.clone()));
        assert_eq!(built.burn_in_ass(), Some(sidecar.as_path()));
        assert_eq!(built.config(), &config);
        assert!(built.effects().is_empty(), "burn-in builder leaves effects alone");
        assert!(!built.loudnorm(), "burn-in builder leaves loudnorm alone");

        let cleared = ExportRunner::new(config.clone()).with_burn_in_ass(None);
        assert_eq!(cleared.burn_in_ass(), None);

        // The builders compose (all plain field setters).
        let both = ExportRunner::new(config)
            .with_effects(vec![effect_state(25.0, 0.0, 0.0, 0.0)])
            .with_loudnorm(true)
            .with_burn_in_ass(Some(sidecar.clone()));
        assert!(both.loudnorm());
        assert_eq!(both.effects().len(), 1);
        assert_eq!(both.burn_in_ass(), Some(sidecar.as_path()));
    }

    #[test]
    fn runner_ctx_for_with_burn_in_adds_t1393_keys_and_builds_subtitles_arg() {
        // T1518/T1393: runner_ctx_for threads burn_in_ass through
        // editor_core_ctx_for_job, adding exactly
        // `captionBurnIn: true` + `captionSidecarPath` over the base
        // runner ctx (wav / totalFrames / videoFilter preserved),
        // and editor-core accepts it (wav injected via config),
        // burning in via `,subtitles='...'` -- no mux, no extra -i.
        let s = settings("render/final.mp4");
        let config = ExportRunnerConfig {
            ffmpeg_program: OsString::from("ffmpeg"),
            wav_path: Some(PathBuf::from("mix.wav")),
            duration_sec: 1.0,
            total_frames: 48,
        };
        let effects = vec![effect_state(25.0, 20.0, -30.0, 4.0)];
        let sidecar = Path::new("render/captions.ass");
        let base = ExportRunner::new(config.clone()).with_effects(effects.clone());
        let burned = base.clone().with_burn_in_ass(Some(sidecar.to_path_buf()));
        let ctx = burned
            .runner_ctx_for(&s)
            .expect("burn-in runner ctx builds");
        assert_eq!(ctx["captionBurnIn"], serde_json::json!(true));
        assert_eq!(ctx["captionBurnIn"].as_bool(), Some(true));
        assert_eq!(
            ctx["captionSidecarPath"],
            serde_json::json!(sidecar.display().to_string())
        );
        let mut expected = base.runner_ctx_for(&s).expect("base runner ctx builds");
        // burn_in None (base/default) -> no caption keys.
        assert!(expected.get("captionBurnIn").is_none(), "{expected}");
        assert!(expected.get("captionSidecarPath").is_none(), "{expected}");
        expected["captionBurnIn"] = serde_json::json!(true);
        expected["captionSidecarPath"] = serde_json::json!(sidecar.display().to_string());
        assert_eq!(ctx, expected);
        assert_eq!(ctx["audioWavPath"], serde_json::json!("mix.wav"));
        assert_eq!(ctx["totalFrames"], serde_json::json!(48));
        assert!(ctx["videoFilter"].is_string(), "effects chain preserved: {ctx}");
        assert!(ctx.get("loudnorm").is_none(), "{ctx}");

        let args = build_editor_core_ffmpeg_args_for_ctx(&ctx)
            .expect("editor-core accepts burn-in runner ctx");
        let a: Vec<String> = args.iter().map(|arg| arg.to_string_lossy().into_owned()).collect();
        let joined = a.join(" ");
        assert!(
            joined.contains(",subtitles='") && joined.contains("captions.ass'"),
            "{joined}"
        );
        assert!(!a.iter().any(|arg| arg == "mov_text"), "{joined}");
        let sidecar_display = sidecar.display().to_string();
        assert!(
            !a.iter().any(|arg| arg == &sidecar_display),
            "burn-in must not add a sidecar -i input: {joined}"
        );
        assert_eq!(a.iter().filter(|arg| arg.as_str() == "-vf").count(), 1);
    }

    #[test]
    fn runner_ctx_with_burn_in_preserved_across_loudnorm_plan_pairs() {
        // T1518/T1470: execute hands runner_ctx_with the
        // plan-resolved (wav, loudnorm) pair -- two-pass success
        // (scratch WAV, key off), single-pass fallback (original
        // WAV, key on), no-audio fallback (no WAV, key off), and
        // plain loudnorm-off -- and runner_ctx_with re-reads
        // burn_in_ass independently of that pair; its overlay
        // inserts only audioWavPath / totalFrames / videoFilter,
        // so the caption keys survive every loudnorm outcome.
        let s = settings("render/final.mp4");
        let config = ExportRunnerConfig {
            ffmpeg_program: OsString::from("ffmpeg"),
            wav_path: Some(PathBuf::from("mix.wav")),
            duration_sec: 1.0,
            total_frames: 48,
        };
        let sidecar = Path::new("render/captions.ass");
        let runner =
            ExportRunner::new(config).with_burn_in_ass(Some(sidecar.to_path_buf()));

        let cases: [BurnInCtxCase<'_>; 4] = [
            (Some(Path::new("openreel-loudnorm-1-0.wav")), false, "two-pass"),
            (Some(Path::new("mix.wav")), true, "single-pass fallback"),
            (None, false, "no-audio fallback"),
            (Some(Path::new("mix.wav")), false, "loudnorm off"),
        ];
        for (wav_path, loudnorm, outcome) in cases {
            let ctx = runner
                .runner_ctx_with(&s, wav_path, loudnorm)
                .expect("burn-in ctx builds for every loudnorm plan pair");
            assert_eq!(ctx["captionBurnIn"], serde_json::json!(true), "{outcome}: {ctx}");
            assert_eq!(
                ctx["captionSidecarPath"],
                serde_json::json!(sidecar.display().to_string()),
                "{outcome}: {ctx}"
            );
            assert_eq!(
                ctx["audioWavPath"],
                wav_path.map_or(serde_json::Value::Null, |path| {
                    serde_json::json!(path.to_string_lossy().into_owned())
                }),
                "{outcome}: {ctx}"
            );
            assert_eq!(ctx.get("loudnorm").is_some(), loudnorm, "{outcome}: {ctx}");
            if loudnorm {
                assert_eq!(ctx["loudnorm"], serde_json::json!(true));
            }
        }

        // Public form with both toggles on and the wav injected via
        // config: editor-core accepts and emits BOTH the
        // single-pass loudnorm `-af` and the burn-in subtitles `-vf`.
        let both = runner.clone().with_loudnorm(true);
        let ctx = both
            .runner_ctx_for(&s)
            .expect("burn-in + loudnorm runner ctx builds");
        assert_eq!(ctx["loudnorm"], serde_json::json!(true));
        assert_eq!(ctx["captionBurnIn"], serde_json::json!(true));
        assert_eq!(
            ctx["captionSidecarPath"],
            serde_json::json!(sidecar.display().to_string())
        );
        let args = build_editor_core_ffmpeg_args_for_ctx(&ctx)
            .expect("editor-core accepts burn-in + loudnorm runner ctx");
        let a: Vec<String> = args.iter().map(|arg| arg.to_string_lossy().into_owned()).collect();
        let joined = a.join(" ");
        assert!(
            a.windows(2).any(|w| w[0] == "-af" && w[1] == "loudnorm=I=-16:TP=-1.5:LRA=11:linear=true"),
            "{joined}"
        );
        assert!(
            joined.contains(",subtitles='") && joined.contains("captions.ass'"),
            "{joined}"
        );
    }

    #[test]
    fn runner_ctx_for_burn_in_bad_path_propagates_err_and_none_has_no_caption_keys() {
        // T1518/T1393: an unrepresentable sidecar propagates
        // with_caption_burn_in's Err naming ctx.captionSidecarPath
        // (loudnorm on or off); `None` (default or explicit) inserts
        // neither caption key.
        let s = settings("render/final.mp4");
        for loudnorm in [false, true] {
            for path in ["   ", "/tmp/cap'test/captions.ass"] {
                let mut runner = ExportRunner::new(ExportRunnerConfig::new(48, 1.0));
                runner.set_loudnorm(loudnorm);
                runner.set_burn_in_ass(Some(PathBuf::from(path)));
                let err = runner
                    .runner_ctx_for(&s)
                    .expect_err("bad burn-in path must propagate");
                assert!(
                    err.contains("ctx.captionSidecarPath"),
                    "loudnorm={loudnorm} path={path:?}: {err}"
                );
            }
        }
        let plain = ExportRunner::new(ExportRunnerConfig::new(48, 1.0))
            .with_burn_in_ass(None)
            .runner_ctx_for(&s)
            .expect("no burn-in ctx builds");
        assert!(plain.get("captionBurnIn").is_none(), "{plain}");
        assert!(plain.get("captionSidecarPath").is_none(), "{plain}");
    }

    #[test]
    fn loudnorm_plan_matrix_covers_every_toggle_wav_and_ffmpeg_combination() {
        // T1470 (LOUDNORM-RUNNER-SPEC §8.1): the pure plan's full
        // matrix -- toggle off dominates every other input.
        let wav = Path::new("mixdown.wav");
        for ffmpeg_exists in [false, true] {
            for wav_arg in [None, Some(wav)] {
                assert_eq!(
                    loudnorm_plan(wav_arg, false, ffmpeg_exists),
                    LoudnormPlan::Off,
                    "toggle off: wav={wav_arg:?} ffmpeg_exists={ffmpeg_exists}"
                );
            }
        }
        // Loudnorm on, no WAV: fallback naming the missing WAV --
        // whether or not ffmpeg exists (WAV is checked first).
        let no_wav = LoudnormPlan::SinglePassFallback {
            reason: "missing audio WAV: no mixdown WAV path configured".to_string(),
        };
        assert_eq!(loudnorm_plan(None, true, true), no_wav);
        assert_eq!(loudnorm_plan(None, true, false), no_wav);
        if let LoudnormPlan::SinglePassFallback { reason } = &no_wav {
            assert!(reason.contains("WAV"), "reason names the missing WAV: {reason}");
        } else {
            panic!("expected the no-WAV fallback plan");
        }
        // Loudnorm on, WAV present, ffmpeg missing: fallback naming ffmpeg.
        assert_eq!(
            loudnorm_plan(Some(wav), true, false),
            LoudnormPlan::SinglePassFallback {
                reason: "ffmpeg not found".to_string()
            }
        );
        // Loudnorm on, WAV present, ffmpeg exists: measured two-pass
        // over exactly that source WAV.
        assert_eq!(
            loudnorm_plan(Some(wav), true, true),
            LoudnormPlan::TwoPass {
                source_wav: wav.to_path_buf()
            }
        );
    }

    #[test]
    fn loudnorm_prepass_timeout_scales_with_duration_unknown_caps_and_override_replaces() {
        // T1632 (RUNNER-TIMEOUT-POLICY §5/§3.2/§3.4): both loudnorm
        // passes budget `30 s + 6 s per media-minute`, cap 1800 s.
        // The runner's duration source is `ExportRunnerConfig::
        // duration_sec` when `> 0`; `0` / negative / NaN is unknown
        // -> cap. The override is injected (`None` here) so the
        // budget never depends on the test process environment.
        assert_eq!(
            loudnorm_prepass_timeout(600.0, None),
            Duration::from_secs(90),
            "10 min -> 30 + 6*10 (§5 worked example)"
        );
        assert_eq!(
            loudnorm_prepass_timeout(7_200.0, None),
            Duration::from_secs(750),
            "2 h -> 30 + 6*120 (§5 worked example)"
        );
        assert_eq!(loudnorm_prepass_timeout(60.0, None), Duration::from_secs(36));
        for unknown in [0.0, -1.0, f64::NAN] {
            assert_eq!(
                loudnorm_prepass_timeout(unknown, None),
                Duration::from_secs(1800),
                "unknown duration {unknown} -> cap"
            );
        }
        // §3.4: a present override replaces the computed budget
        // outright, known or unknown duration alike.
        assert_eq!(
            loudnorm_prepass_timeout(600.0, Some(Duration::from_secs(3600))),
            Duration::from_secs(3600)
        );
        assert_eq!(
            loudnorm_prepass_timeout(0.0, Some(Duration::from_secs(45))),
            Duration::from_secs(45)
        );
    }

    #[test]
    fn loudnorm_timed_missing_ffmpeg_fails_fast_with_not_found_not_timeout() {
        // T1632 timeout classification, deterministic leg (T1642: via
        // the `*_with_timeout_and_cancel` runners `execute` now calls;
        // T2723: the apply leg is the targeted variant at the legacy
        // defaults, exactly as `execute` resolves its None target):
        // with a missing ffmpeg program the `exists()` check fires
        // before any spawn, deadline or cancel poll -- proven here by
        // passing a SET cancel flag, which would otherwise yield the
        // bare `export cancelled` -- so both passes return the
        // existing `ffmpeg not found: {path}` string, never a
        // `timed out after ...` string. (A real expiry needs a
        // sleeping fake binary, so no such harness is faked here;
        // the fallback classification of a genuine timeout `Err` is
        // the unchanged execute arms asserted by the T1470 tests.)
        let missing = Path::new("openreel-t1632-no-such-ffmpeg");
        let wav = Path::new("mixdown.wav");
        let budget = loudnorm_prepass_timeout(600.0, None);
        let cancelled = AtomicBool::new(true);
        let expected = format!("ffmpeg not found: {}", missing.display());
        assert_eq!(
            editor_core::audio_probe::measure_loudnorm_with_timeout_and_cancel(
                missing,
                wav,
                budget,
                Some(&cancelled),
            )
            .expect_err("missing ffmpeg must fail the measure pass"),
            expected
        );
        let measured = editor_core::audio_probe::LoudnormStats {
            input_i: -16.0,
            input_tp: -1.0,
            input_lra: 11.0,
            input_thresh: -26.0,
            target_offset: 0.0,
        };
        assert_eq!(
            editor_core::audio_probe::apply_loudnorm_to_wav_with_target_and_timeout_and_cancel(
                missing,
                wav,
                Path::new("loudnorm.wav"),
                &measured,
                editor_core::audio_probe::DEFAULT_LOUDNORM_TARGET_LUFS,
                editor_core::audio_probe::DEFAULT_LOUDNORM_TRUE_PEAK_DBTP,
                budget,
                Some(&cancelled),
            )
            .expect_err("missing ffmpeg must fail the apply pass"),
            expected
        );
    }

    #[test]
    fn loudnorm_prepass_pre_cancelled_runner_returns_cancelled_before_measure() {
        use std::sync::atomic::AtomicU64;

        // T1642 deterministic leg: loudnorm on + WAV present + an
        // existing (but unspawnable) ffmpeg path (`"."`, the
        // audio_probe tests' exists-but-cannot-spawn discriminator)
        // plans the measured two-pass, so only the pre-pass cancel
        // discipline can stop it before measure. With the runner's
        // flag preset, `execute` must return the bare cancelled error
        // with no fallback warning recorded and no provider call --
        // i.e. the cancelled path, never the single-pass fallback a
        // measure `Err` would otherwise take, and measure never
        // spawns. (The background wrappers key `Cancelled` off
        // `is_cancelled()` on this same return, as the pre-cancelled
        // native test asserts for its path.)
        let calls = Arc::new(AtomicU64::new(0));
        let provider_calls = Arc::clone(&calls);
        let runner = ExportRunner::new(ExportRunnerConfig {
            ffmpeg_program: OsString::from("."),
            wav_path: Some(PathBuf::from("mixdown.wav")),
            duration_sec: 1.0,
            total_frames: 2,
        })
        .with_loudnorm(true);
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
            .expect_err("a pre-cancelled loudnorm runner must not encode");
        assert_eq!(err, EXPORT_CANCELLED_ERROR);
        assert_eq!(calls.load(Ordering::SeqCst), 0, "provider must not be called");
        assert_eq!(
            runner.take_warning(),
            None,
            "no single-pass fallback warning on the cancelled path"
        );
    }

    #[test]
    fn loudnorm_temp_wav_paths_are_unique_and_guard_removes_file_on_drop() {
        // T1470 temp discipline (§6.2): pid+counter names never collide
        // across concurrent scratches, and the RAII guard removes the
        // scratch WAV when it drops (execute's every-exit cleanup).
        let first = loudnorm_temp_wav_path();
        let second = loudnorm_temp_wav_path();
        assert_ne!(first, second, "counter keeps scratches distinct");
        let name = first.file_name().expect("temp path has a file name").to_string_lossy();
        assert!(name.starts_with("openreel-loudnorm-"), "{name}");
        assert!(name.ends_with(".wav"), "{name}");

        std::fs::write(&first, b"scratch").unwrap();
        assert!(first.is_file());
        drop(LoudnormTempWav::new(first.clone()));
        assert!(!first.exists(), "guard drop removes the scratch WAV");
    }

    #[test]
    fn runner_loudnorm_ffmpeg_missing_with_wav_falls_back_single_pass_and_warns_job() {
        use std::sync::atomic::AtomicU64;

        // T1470 execute-level fallback (exists-check only -- no real
        // ffmpeg is ever executed): loudnorm on + WAV present +
        // nonexistent ffmpeg program plans SinglePassFallback, so the
        // ctx builds with `loudnorm: true` over the original WAV and
        // the run reaches the spawn (which fails named). The §8.2
        // stage-named warning must land on the job, and the runner
        // slot must be consumed by the background wrapper.
        let mut queue = ExportQueue::new();
        let id = queue.enqueue(settings("render/final.mp4"), "Final");
        let queue = shared(queue);

        let calls = Arc::new(AtomicU64::new(0));
        let provider_calls = Arc::clone(&calls);
        let runner = Arc::new(
            ExportRunner::new(ExportRunnerConfig {
                ffmpeg_program: OsString::from("openreel-t1470-no-such-ffmpeg"),
                wav_path: Some(PathBuf::from("mixdown.wav")),
                duration_sec: 1.0,
                total_frames: 2,
            })
            .with_loudnorm(true),
        );
        let handle = run_next_in_background_with_runner(
            Arc::clone(&queue),
            Arc::clone(&runner),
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
                    !error.contains("ctx.loudnorm"),
                    "single-pass ctx over the present WAV must build, got: {error}"
                );
            }
            other => panic!("expected Failed (spawn), got {other:?}"),
        }
        let locked = lock(&queue);
        assert_eq!(
            job_warning(&locked, id),
            Some(
                "stage 'loudness': measured loudnorm failed (ffmpeg not found); \
                 falling back to single-pass loudnorm"
            ),
        );
        assert_eq!(
            locked.get(id).unwrap().warning,
            Some(
                "stage 'loudness': measured loudnorm failed (ffmpeg not found); \
                 falling back to single-pass loudnorm"
                    .to_string()
            )
        );
        drop(locked);
        assert_eq!(
            runner.take_warning(),
            None,
            "background wrapper consumed the slot into the job warning"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0, "spawn failed before any frame feed");
    }

    #[test]
    fn runner_loudnorm_without_wav_warns_no_audio_and_still_reaches_spawn() {
        use std::sync::atomic::AtomicU64;

        // T1470 §8.1 no-audio row, execute-level: loudnorm on with no
        // WAV must NOT build a `loudnorm: true` ctx (editor-core would
        // reject it without `audioWavPath`); the encode proceeds
        // video-only, reaches the spawn (fails named here), and the
        // job carries the spec's no-audio warning verbatim.
        let mut queue = ExportQueue::new();
        let id = queue.enqueue(settings("render/final.mp4"), "Final");
        let queue = shared(queue);

        let calls = Arc::new(AtomicU64::new(0));
        let provider_calls = Arc::clone(&calls);
        let runner = Arc::new(
            ExportRunner::new(ExportRunnerConfig {
                ffmpeg_program: OsString::from("openreel-t1470-no-such-ffmpeg"),
                wav_path: None,
                duration_sec: 1.0,
                total_frames: 2,
            })
            .with_loudnorm(true),
        );
        let handle = run_next_in_background_with_runner(
            Arc::clone(&queue),
            Arc::clone(&runner),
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
                    !error.contains("ctx.loudnorm"),
                    "no-WAV fallback must not emit the loudnorm ctx key, got: {error}"
                );
            }
            other => panic!("expected Failed (spawn), got {other:?}"),
        }
        let locked = lock(&queue);
        assert_eq!(
            job_warning(&locked, id),
            Some("loudness normalize ignored: no audio track in this export")
        );
        drop(locked);
        assert_eq!(runner.take_warning(), None, "wrapper consumed the slot");
        assert_eq!(calls.load(Ordering::SeqCst), 0, "spawn failed before any frame feed");
    }

    #[test]
    fn runner_with_effects_cancelled_short_circuits_before_provider() {
        use std::sync::atomic::AtomicU64;

        // Effects must not change the pre-spawn discipline: validation
        // and the (effects-aware) argv build succeed, then the cancel
        // flag stops the run before any spawn/provider call.
        let calls = Arc::new(AtomicU64::new(0));
        let provider_calls = Arc::clone(&calls);
        let mut runner = ExportRunner::new(ExportRunnerConfig::new(2, 1.0));
        runner.set_effects(vec![effect_state(25.0, 0.0, 0.0, 0.0)]);
        runner.cancel();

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

    /// Unique empty directory under the OS temp dir for one test (the
    /// `project_io.rs` test pattern).
    fn persistence_temp_dir(tag: &str) -> PathBuf {
        let unique = format!(
            "openreel-native-editor-export-queue-{tag}-test-{}-{}",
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
    fn queue_persistence_roundtrip_preserves_queued_terminal_settings_and_ids() {
        let mut queue = ExportQueue::new();
        let queued = queue.enqueue(settings("render/final cut.mp4"), "Final cut");
        // Non-default settings fields must survive verbatim, not reset
        // to ExportSettings::default().
        queue.jobs[0].settings.width = 1280;
        queue.jobs[0].settings.height = 720;
        queue.jobs[0].settings.fps = 29.97;
        queue.jobs[0].settings.video_bitrate_kbps = 8000;
        queue.jobs[0].settings.audio_bitrate_kbps = 128;
        let running = queue.enqueue(settings("render/running.mp4"), "Running render");
        let done = queue.enqueue(settings("render/done.mp4"), "Done render");
        let failed = queue.enqueue(settings("render/failed.mp4"), "Failed render");
        let cancelled = queue.enqueue(settings("render/cancelled.mp4"), "Cancelled render");
        queue.jobs[1].state = JobState::Running { progress01: 0.75 };
        queue.jobs[2].state = JobState::Done {
            path: PathBuf::from("render/done.mp4"),
        };
        queue.jobs[3].state = JobState::Failed {
            error: "encode exploded".to_string(),
        };
        queue.jobs[4].state = JobState::Cancelled;

        let expected_settings: Vec<ExportSettings> =
            queue.jobs.iter().map(|job| job.settings.clone()).collect();
        let json = queue_to_json(&queue);

        let value: serde_json::Value =
            serde_json::from_str(&json).expect("queue_to_json emits valid JSON");
        assert_eq!(value["version"], serde_json::json!(EXPORT_QUEUE_SNAPSHOT_VERSION));
        assert_eq!(value["jobs"].as_array().expect("jobs array").len(), 5);

        let restored = queue_from_json(&json).expect("snapshot loads");
        assert_eq!(restored.len(), 5);
        let ids: Vec<ExportJobId> = restored.jobs.iter().map(|job| job.id).collect();
        assert_eq!(ids, vec![queued, running, done, failed, cancelled]);
        for (job, expected) in restored.jobs.iter().zip(&expected_settings) {
            assert_eq!(&job.settings, expected);
        }
        assert_eq!(restored.get(queued).unwrap().label, "Final cut");
        assert_eq!(restored.get(queued).unwrap().state, JobState::Queued);
        // Interrupted encode: Running restarts queued, never resumes.
        assert_eq!(restored.get(running).unwrap().state, JobState::Queued);
        // Terminal jobs are preserved exactly as-is.
        assert_eq!(
            restored.get(done).unwrap().state,
            JobState::Done {
                path: PathBuf::from("render/done.mp4")
            }
        );
        assert_eq!(
            restored.get(failed).unwrap().state,
            JobState::Failed {
                error: "encode exploded".to_string()
            }
        );
        assert_eq!(restored.get(cancelled).unwrap().state, JobState::Cancelled);

        // Serializing must not mutate the source queue.
        assert_eq!(
            queue.get(running).unwrap().state,
            JobState::Running { progress01: 0.75 }
        );

        // The id counter survives the reload: no id is ever reused.
        let mut restored = restored;
        let later = restored.enqueue(settings("render/later.mp4"), "Later");
        assert_eq!(later, ExportJobId(6));
    }

    #[test]
    fn queue_persistence_running_job_restarts_queued_and_never_resumes() {
        let mut queue = ExportQueue::new();
        let running = queue.enqueue(settings("render/mid-encode.mp4"), "Mid encode");
        queue.jobs[0].state = JobState::Running { progress01: 0.6 };

        // The file records reality (still Running at save time)...
        let json = queue_to_json(&queue);
        assert!(json.contains("Running"), "{json}");

        // ...but the restored job restarts from the front of the line.
        let restored = queue_from_json(&json).expect("snapshot loads");
        assert_eq!(restored.get(running).unwrap().state, JobState::Queued);
        assert_eq!(restored.next_queued().map(|job| job.id), Some(running));
    }

    #[test]
    fn queue_persistence_mkv_settings_survive_snapshot_roundtrip() {
        // T1059: MKV settings survive the persistence DTO both ways --
        // `from_settings` writes `as_str()` ("mkv", already the case)
        // and `to_settings` now accepts it instead of Err-ing unknown.
        let mut mkv = settings("render/final.mkv");
        mkv.format = ExportFormat::Mkv;

        let snapshot = ExportSettingsSnapshot::from_settings(&mkv);
        assert_eq!(snapshot.format, "mkv");
        assert_eq!(snapshot.to_settings().expect("mkv snapshot converts back"), mkv);

        // Full queue JSON round-trip preserves the MKV container.
        let mut queue = ExportQueue::new();
        let id = queue.enqueue(mkv.clone(), "MKV render");
        let json = queue_to_json(&queue);
        assert!(json.contains("\"format\": \"mkv\""), "{json}");
        let restored = queue_from_json(&json).expect("mkv snapshot loads");
        assert_eq!(restored.get(id).unwrap().settings, mkv);
        assert_eq!(restored.get(id).unwrap().settings.format, ExportFormat::Mkv);

        // MP4 settings are unchanged (the pre-T1059 snapshot shape).
        let mp4 = settings("render/final.mp4");
        let snapshot = ExportSettingsSnapshot::from_settings(&mp4);
        assert_eq!(snapshot.format, "mp4");
        assert_eq!(snapshot.to_settings().expect("mp4 snapshot converts back"), mp4);
    }

    #[test]
    fn queue_persistence_empty_and_cleared_queues_roundtrip_without_reusing_ids() {
        let restored =
            queue_from_json(&queue_to_json(&ExportQueue::new())).expect("empty queue loads");
        assert!(restored.is_empty());
        let mut restored = restored;
        assert_eq!(restored.enqueue(settings("a.mp4"), "a"), ExportJobId(1));

        // A queue emptied by clear_finished still carries its counter:
        // reloading must not hand out an old id again.
        let mut queue = ExportQueue::new();
        queue.enqueue(settings("a.mp4"), "a");
        queue.enqueue(settings("b.mp4"), "b");
        queue.jobs[0].state = JobState::Done {
            path: PathBuf::from("a.mp4"),
        };
        queue.jobs[1].state = JobState::Cancelled;
        assert_eq!(queue.clear_finished(), 2);

        let mut restored =
            queue_from_json(&queue_to_json(&queue)).expect("cleared queue loads");
        assert!(restored.is_empty());
        assert_eq!(restored.enqueue(settings("c.mp4"), "c"), ExportJobId(3));
    }

    #[test]
    fn queue_persistence_invalid_snapshots_are_errors_not_panics() {
        for bad in ["", "not json", "{}", "[]", "{\"version\":1}"] {
            let err = queue_from_json(bad).expect_err("invalid snapshot must fail");
            assert!(
                err.contains("invalid export queue JSON"),
                "{bad:?} -> {err}"
            );
        }

        let future = "{\"version\":99,\"next_id\":1,\"jobs\":[]}";
        let err = queue_from_json(future).expect_err("future version rejected");
        assert!(err.contains("unsupported export queue snapshot version 99"), "{err}");

        let job =
            "{\"id\":1,\"label\":\"a\",\"settings\":{\"output_path\":\"a.mp4\",\"width\":1920,\
             \"height\":1080,\"fps\":30.0,\"video_bitrate_kbps\":5000,\
             \"audio_bitrate_kbps\":192,\"format\":\"mp4\"},\"state\":\"Queued\"}";
        let duplicate = format!(
            "{{\"version\":1,\"next_id\":3,\"jobs\":[{job},{job}]}}"
        );
        let err = queue_from_json(&duplicate).expect_err("duplicate ids rejected");
        assert!(err.contains("duplicate export job id 1"), "{err}");

        let bad_format = format!(
            "{{\"version\":1,\"next_id\":2,\"jobs\":[{}]}}",
            job.replace("\"mp4\"", "\"webm\"")
        );
        let err = queue_from_json(&bad_format).expect_err("unknown format rejected");
        assert!(err.contains("unsupported export format \"webm\""), "{err}");

        // A missing save file is a named Err, not a panic or empty queue.
        let missing = std::env::temp_dir().join(format!(
            "openreel-export-queue-missing-{}-{}.json",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0)
        ));
        let err = load_queue_from_path(&missing).expect_err("missing file must fail");
        assert!(err.contains("failed to read export queue"), "{err}");
    }

    #[test]
    fn queue_persistence_save_and_load_roundtrip_via_atomic_path_helper() {
        let dir = persistence_temp_dir("path-roundtrip");
        // Nested path: the delegated save creates missing parents.
        let path = dir.join("nested").join("export-queue.json");

        let mut queue = ExportQueue::new();
        let running = queue.enqueue(settings("render/mid-encode.mp4"), "Mid encode");
        queue.jobs[0].settings.fps = 24.0;
        queue.jobs[0].state = JobState::Running { progress01: 0.4 };

        save_queue_to_path(&queue, &path).expect("queue saves atomically");
        assert!(path.is_file());
        let text = std::fs::read_to_string(&path).expect("saved file reads back");
        assert!(text.contains("Mid encode"), "{text}");

        let restored = load_queue_from_path(&path).expect("queue loads from path");
        assert_eq!(
            restored.get(running).unwrap().state,
            JobState::Queued,
            "interrupted encode restarts queued"
        );
        assert_eq!(restored.get(running).unwrap().settings.fps, 24.0);

        // Overwriting reuses project_io's rolling backup: the previous
        // save stays recoverable at <path>.bak.
        assert!(queue.cancel(running));
        save_queue_to_path(&queue, &path).expect("queue overwrites");
        assert!(
            crate::project_io::backup_path_for(&path).is_file(),
            "project_io rolling backup written on overwrite"
        );
        let restored = load_queue_from_path(&path).expect("overwritten queue loads");
        assert_eq!(restored.get(running).unwrap().state, JobState::Cancelled);

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn queue_snapshot_file_roundtrip_preserves_fields_and_creates_parent_dir() {
        let dir = persistence_temp_dir("snapshot-file-roundtrip");
        // Neither `deep` nor `nested` exists yet: saving must create
        // the missing parent chain.
        let path = dir.join("deep").join("nested").join(EXPORT_QUEUE_FILE_NAME);
        assert!(!path.parent().unwrap().exists());

        let mut queue = ExportQueue::new();
        let queued = queue.enqueue(settings("render/final cut.mp4"), "Final cut");
        queue.jobs[0].settings.width = 1280;
        queue.jobs[0].settings.height = 720;
        queue.jobs[0].settings.fps = 29.97;
        queue.jobs[0].settings.video_bitrate_kbps = 8000;
        queue.jobs[0].settings.audio_bitrate_kbps = 128;
        let running = queue.enqueue(settings("render/running.mp4"), "Running render");
        queue.jobs[1].state = JobState::Running { progress01: 0.4 };
        let done = queue.enqueue(settings("render/done.mp4"), "Done render");
        queue.jobs[2].state = JobState::Done {
            path: PathBuf::from("render/done.mp4"),
        };
        queue.jobs[2].attempts = 2;
        queue.jobs[2].warning = Some("fallback notice".to_string());

        save_queue_snapshot(&path, &queue).expect("queue snapshot saves");
        assert!(path.parent().unwrap().is_dir(), "parent chain created");
        assert!(path.is_file());
        // The temp sibling is renamed away, not left behind.
        assert!(!path.with_extension("json.tmp").exists());

        // Expected restore: identical except the interrupted encode
        // restarts queued (sanitize semantics), never resumed.
        let mut expected = queue.clone();
        sanitize_loaded_queue(&mut expected);
        let restored = load_queue_snapshot(&path).expect("queue snapshot loads");
        assert_eq!(restored, expected);
        assert_eq!(restored.get(queued).unwrap().settings.width, 1280);
        assert_eq!(restored.get(queued).unwrap().settings.fps, 29.97);
        assert_eq!(restored.get(running).unwrap().state, JobState::Queued);
        assert_eq!(restored.get(done).unwrap().attempts, 2);
        assert_eq!(
            restored.get(done).unwrap().warning.as_deref(),
            Some("fallback notice")
        );
        // Saving must not mutate the source queue.
        assert_eq!(
            queue.get(running).unwrap().state,
            JobState::Running { progress01: 0.4 }
        );

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn queue_snapshot_load_missing_file_returns_default_empty_queue() {
        let dir = persistence_temp_dir("snapshot-missing");
        let path = dir.join("never-written").join(EXPORT_QUEUE_FILE_NAME);

        let mut restored = load_queue_snapshot(&path).expect("missing snapshot is empty queue");
        assert_eq!(restored, ExportQueue::default());
        assert!(restored.is_empty());
        // The id counter starts at 1, exactly like a fresh queue.
        assert_eq!(
            restored.enqueue(settings("a.mp4"), "a"),
            ExportJobId(1)
        );

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn queue_snapshot_load_malformed_file_errors_naming_path() {
        let dir = persistence_temp_dir("snapshot-malformed");
        let path = dir.join(EXPORT_QUEUE_FILE_NAME);

        std::fs::write(&path, "not json {").expect("malformed snapshot writes");
        let err = load_queue_snapshot(&path).expect_err("malformed snapshot must fail");
        assert!(
            err.contains(&path.display().to_string()),
            "error names the path: {err}"
        );
        assert!(err.contains("invalid export queue snapshot"), "{err}");

        // An empty file is malformed, not missing: still a named Err,
        // never a silently emptied queue.
        std::fs::write(&path, "").expect("empty snapshot writes");
        let err = load_queue_snapshot(&path).expect_err("empty snapshot must fail");
        assert!(
            err.contains(&path.display().to_string()),
            "error names the path: {err}"
        );

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn queue_snapshot_sanitize_resets_running_only_and_keeps_everything_else() {
        let mut queue = ExportQueue::new();
        let running = queue.enqueue(settings("render/running.mp4"), "Running render");
        queue.jobs[0].state = JobState::Running { progress01: 0.75 };
        queue.jobs[0].attempts = 1;
        queue.jobs[0].warning = Some("fallback notice".to_string());
        let done = queue.enqueue(settings("render/done.mp4"), "Done render");
        queue.jobs[1].state = JobState::Done {
            path: PathBuf::from("render/done.mp4"),
        };
        // A queued job whose output directory does not exist is kept:
        // sanitize does no filesystem checks.
        let missing_output =
            queue.enqueue(settings("no/such/dir/missing.mp4"), "Missing output");
        let failed = queue.enqueue(settings("render/failed.mp4"), "Failed render");
        queue.jobs[3].state = JobState::Failed {
            error: "encode exploded".to_string(),
        };

        sanitize_loaded_queue(&mut queue);

        // Volatile marker reset (progress gone with the Running
        // variant); durable fields on the same job survive.
        let reset = queue.get(running).unwrap();
        assert_eq!(reset.state, JobState::Queued);
        assert_eq!(reset.label, "Running render");
        assert_eq!(reset.attempts, 1);
        assert_eq!(reset.warning.as_deref(), Some("fallback notice"));
        assert_eq!(reset.settings.output_path, PathBuf::from("render/running.mp4"));
        // Terminal and queued jobs are untouched, missing output
        // directory and all.
        assert_eq!(
            queue.get(done).unwrap().state,
            JobState::Done {
                path: PathBuf::from("render/done.mp4")
            }
        );
        assert_eq!(queue.get(missing_output).unwrap().state, JobState::Queued);
        assert_eq!(queue.len(), 4);
        assert_eq!(
            queue.get(failed).unwrap().state,
            JobState::Failed {
                error: "encode exploded".to_string()
            }
        );
        assert!(!queue.has_running_job());

        // Idempotent: a second pass changes nothing.
        let mut again = queue.clone();
        sanitize_loaded_queue(&mut again);
        assert_eq!(again, queue);
    }

    #[test]
    fn queue_snapshot_default_path_is_config_dir_export_queue_json() {
        let path = default_queue_path();
        assert_eq!(
            path.file_name().and_then(|name| name.to_str()),
            Some(EXPORT_QUEUE_FILE_NAME)
        );
        let config_dir = crate::settings::config_dir();
        assert_eq!(path.parent(), Some(config_dir.as_path()));
    }

    // --- native-direct queue runner (T1535, spec Phase 1) ----------
    // Deterministic error paths only (like the ExportRunner tests
    // above and export.rs's stage tests): a bogus ffmpeg program
    // fails named at the first stage that needs the binary, so no
    // real ffmpeg is ever executed. Adapted from
    // `runner_missing_ffmpeg_fails_job_with_spawn_message_...` and
    // the loudness fallback harness (`..._falls_back_single_pass_
    // and_warns_job`): same shared-queue / handle-join / state_of
    // shape, with bogus-ffmpeg `OsString` in the runner config.

    fn native_missing_ffmpeg_program() -> OsString {
        OsString::from("openreel-t1535-no-such-ffmpeg-program")
    }

    fn native_video_clip() -> crate::export::ExportClipSpec {
        crate::export::ExportClipSpec {
            source: PathBuf::from("a.mp4"),
            in_sec: 0.0,
            out_sec: 2.0,
            timeline_start: 0.0,
            width: 1280,
            height: 720,
            speed: 1.0,
            fps: 30.0,
            stabilization: None,
            color_grading: None,
            hsl_sectors: None,
            warp: None,
            role: crate::export::ClipRole::Base,
            crop: None,
            chroma_key: None,
            masks: Vec::new(),
            transform: None,
        }
    }

    fn native_stabilized_clip() -> crate::export::ExportClipSpec {
        let mut clip = native_video_clip();
        clip.stabilization = Some(crate::export::VidstabSettings::new(0.5));
        clip
    }

    fn native_audio_clip() -> crate::audio_mixdown::MixdownClip {
        crate::audio_mixdown::MixdownClip::new(PathBuf::from("a.wav"), 0.0, 2.0, 0.0)
    }

    fn native_plan(with_audio: bool) -> NativeExportPlan {
        NativeExportPlan::new(
            vec![native_video_clip()],
            if with_audio {
                vec![native_audio_clip()]
            } else {
                Vec::new()
            },
            2.0,
        )
    }

    fn native_runner() -> ExportRunner {
        ExportRunner::new(ExportRunnerConfig {
            ffmpeg_program: native_missing_ffmpeg_program(),
            wav_path: None,
            duration_sec: 2.0,
            // Native jobs carry no frame count: `total_frames == 0`
            // must never trip the legacy pipe gate on this path.
            total_frames: 0,
        })
    }

    /// A pre-existing output file with sentinel bytes, unique per
    /// test tag + process: failed/cancelled native runs must leave
    /// it byte-identical (spec §5/§13.11).
    fn native_sentinel_output(tag: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "openreel-t1535-{tag}-{}.mp4",
            std::process::id()
        ));
        std::fs::write(&path, b"previous good export").expect("sentinel output writes");
        path
    }

    #[test]
    fn native_missing_ffmpeg_with_audio_fails_job_at_mixdown_stage_and_preserves_output() {
        let output = native_sentinel_output("mixdown");
        let mut queue = ExportQueue::new();
        let id = queue.enqueue(settings(&output.to_string_lossy()), "Native");
        let queue = shared(queue);
        let runner = Arc::new(native_runner());

        let handle = run_next_in_background_native(
            Arc::clone(&queue),
            Arc::clone(&runner),
            native_plan(true),
        )
        .expect("a queued job was claimed");
        assert_eq!(handle.join().expect("runner thread"), id);

        match state_of(&queue, id) {
            JobState::Failed { error } => {
                assert_eq!(
                    error,
                    format!(
                        "stage 'mixdown': ffmpeg not found: {}",
                        native_missing_ffmpeg_program().to_string_lossy()
                    )
                );
                assert_eq!(error.matches("stage 'mixdown':").count(), 1, "{error}");
                assert!(!error.contains("total_frames"), "{error}");
                assert!(!error.contains(FRAME_PROVIDER_NOT_WIRED_ERROR), "{error}");
            }
            other => panic!("expected Failed at stage 'mixdown', got {other:?}"),
        }
        assert_eq!(runner.take_warning(), None, "no fallback warning on this path");
        assert_eq!(
            std::fs::read(&output).expect("sentinel output still reads"),
            b"previous good export",
            "failed native export must not touch the previous output"
        );
        let _ = std::fs::remove_file(&output);
    }

    #[test]
    fn native_missing_ffmpeg_video_only_fails_at_video_stage() {
        // Empty audio plan: stage 'mixdown' is skipped entirely, so
        // the missing binary first surfaces at stage 'video'.
        let mut queue = ExportQueue::new();
        let id = queue.enqueue(settings("render/final.mp4"), "Native");
        let queue = shared(queue);

        let handle = run_next_in_background_native(
            Arc::clone(&queue),
            Arc::new(native_runner()),
            native_plan(false),
        )
        .expect("a queued job was claimed");
        assert_eq!(handle.join().expect("runner thread"), id);

        match state_of(&queue, id) {
            JobState::Failed { error } => {
                assert_eq!(
                    error,
                    format!(
                        "stage 'video': ffmpeg not found: {}",
                        native_missing_ffmpeg_program().to_string_lossy()
                    )
                );
                assert!(!error.contains("mixdown"), "{error}");
            }
            other => panic!("expected Failed at stage 'video', got {other:?}"),
        }
    }

    #[test]
    fn native_stabilized_plan_fails_at_stabilize_stage_and_preserves_output() {
        // A stabilized clip schedules stage 'stabilize' FIRST:
        // against the bogus ffmpeg the probe gate fails it named
        // (no silent unstabilized export), before mixdown/video,
        // and the sentinel output stays byte-identical.
        let output = native_sentinel_output("stabilize");
        let mut queue = ExportQueue::new();
        let id = queue.enqueue(settings(&output.to_string_lossy()), "Native");
        let queue = shared(queue);
        let runner = Arc::new(native_runner());
        let plan = NativeExportPlan::new(
            vec![native_stabilized_clip()],
            vec![native_audio_clip()],
            2.0,
        );

        let handle = run_next_in_background_native(
            Arc::clone(&queue),
            Arc::clone(&runner),
            plan,
        )
        .expect("a queued job was claimed");
        assert_eq!(handle.join().expect("runner thread"), id);

        match state_of(&queue, id) {
            JobState::Failed { error } => {
                assert_eq!(
                    error,
                    "stage 'stabilize': stabilization unavailable (ffmpeg has no \
                     'vidstabdetect'/'vidstabtransform' filter)"
                );
                assert_eq!(error.matches("stage 'stabilize':").count(), 1, "{error}");
                assert!(!error.contains("stage 'video'"), "{error}");
            }
            other => panic!("expected Failed at stage 'stabilize', got {other:?}"),
        }
        assert_eq!(runner.take_warning(), None, "no fallback warning on this path");
        assert_eq!(
            std::fs::read(&output).expect("sentinel output still reads"),
            b"previous good export",
            "failed native export must not touch the previous output"
        );
        let _ = std::fs::remove_file(&output);
    }

    #[test]
    fn native_stabilize_stage_selection_and_weights() {
        use NativeExportStage::{Loudness, Mixdown, Mux, Stabilize, Video};
        let approx = |a: f32, b: f32| (a - b).abs() < 1e-6;

        // Plan selection (the loudnorm-plan mirror): 'stabilize'
        // runs first iff some clip requests it, independently of
        // audio/loudness; unstabilized plans are unchanged.
        let stabilized = |with_audio: bool| {
            NativeExportPlan::new(
                vec![native_stabilized_clip()],
                if with_audio {
                    vec![native_audio_clip()]
                } else {
                    Vec::new()
                },
                2.0,
            )
        };
        assert_eq!(
            stabilized(true).stages_run(true),
            vec![Stabilize, Mixdown, Loudness, Video, Mux]
        );
        assert_eq!(
            stabilized(true).stages_run(false),
            vec![Stabilize, Mixdown, Video, Mux]
        );
        assert_eq!(
            stabilized(false).stages_run(true),
            vec![Stabilize, Video, Mux]
        );

        // Weights: stabilize takes 10% from video (70%), every
        // other row unchanged. Video-only stabilized run:
        // .10/.70/.10 renormalised over .90.
        let run = [Stabilize, Video, Mux];
        assert!(approx(stage_progress01(0, &run, 0.0), 0.0));
        assert!(approx(stage_progress01(0, &run, 1.0), 0.10 / 0.90));
        assert!(approx(stage_progress01(1, &run, 0.0), 0.10 / 0.90));
        assert!(approx(stage_progress01(1, &run, 1.0), 0.80 / 0.90));
        assert!(approx(stage_progress01(2, &run, 1.0), 1.0));
        // Full row sums to exactly 100 before renormalisation:
        // stabilize .10 / mixdown .10 / loudness .05 / video .70 /
        // mux .05.
        let run = [Stabilize, Mixdown, Loudness, Video, Mux];
        assert!(approx(stage_progress01(0, &run, 1.0), 0.10));
        assert!(approx(stage_progress01(1, &run, 1.0), 0.20));
        assert!(approx(stage_progress01(2, &run, 1.0), 0.25));
        assert!(approx(stage_progress01(3, &run, 1.0), 0.95));
        assert!(approx(stage_progress01(4, &run, 1.0), 1.0));
        // Monotonic across the stabilize -> video boundary.
        let endpoints: Vec<f32> = (0..run.len())
            .map(|index| stage_progress01(index, &run, 1.0))
            .collect();
        assert!(
            endpoints.windows(2).all(|pair| pair[1] >= pair[0]),
            "{endpoints:?}"
        );
    }

    #[test]
    fn native_loudnorm_without_audio_warns_no_audio_and_fails_at_video_stage() {
        // Loudnorm requested but the plan has no audio clips: the
        // loudness stage is skipped, the spec's no-audio warning
        // lands on the job (T1451 slot, via the runner slot), and
        // the bogus ffmpeg then fails the job at stage 'video' --
        // mirroring the legacy no-WAV loudnorm harness above.
        let mut queue = ExportQueue::new();
        let id = queue.enqueue(settings("render/final.mp4"), "Native");
        let queue = shared(queue);
        let runner = Arc::new(native_runner().with_loudnorm(true));

        let handle = run_next_in_background_native(
            Arc::clone(&queue),
            Arc::clone(&runner),
            native_plan(false),
        )
        .expect("a queued job was claimed");
        assert_eq!(handle.join().expect("runner thread"), id);

        match state_of(&queue, id) {
            JobState::Failed { error } => {
                assert!(
                    error.starts_with("stage 'video': ffmpeg not found:"),
                    "{error}"
                );
            }
            other => panic!("expected Failed at stage 'video', got {other:?}"),
        }
        let locked = lock(&queue);
        assert_eq!(
            job_warning(&locked, id),
            Some("loudness normalize ignored: no audio track in this export")
        );
        drop(locked);
        assert_eq!(runner.take_warning(), None, "wrapper consumed the slot");
    }

    #[test]
    fn native_pre_cancelled_runner_lands_cancelled_not_failed_and_preserves_output() {
        // Cancel token handling (spec §7 as the blocking stage
        // runners allow): a flag set before the run stops it at the
        // first pre-stage check -- `Cancelled`, never `Failed` --
        // and the sentinel output is untouched (no stage ran).
        let output = native_sentinel_output("cancelled");
        let mut queue = ExportQueue::new();
        let id = queue.enqueue(settings(&output.to_string_lossy()), "Native");
        let queue = shared(queue);
        let runner = Arc::new(native_runner());
        runner.cancel();

        let handle = run_next_in_background_native(
            Arc::clone(&queue),
            Arc::clone(&runner),
            native_plan(true),
        )
        .expect("a queued job was claimed");
        assert_eq!(handle.join().expect("runner thread"), id);
        assert_eq!(
            state_of(&queue, id),
            JobState::Cancelled,
            "cancelled is never recorded as Failed"
        );
        assert_eq!(
            std::fs::read(&output).expect("sentinel output still reads"),
            b"previous good export"
        );
        let _ = std::fs::remove_file(&output);
    }

    #[test]
    fn native_empty_output_fails_at_finish_stage_before_any_spawn() {
        let runner = native_runner();
        // `Arc<Mutex<_>>` capture: `run_native` progress is `'static`
        // (the `StageObserver` sink shape), so a borrowed `Vec` no
        // longer satisfies the bound.
        let reported = Arc::new(Mutex::new(Vec::new()));
        let reported_sink = Arc::clone(&reported);
        let err = runner
            .run_native(
                &settings(""),
                &native_plan(true),
                move |progress01: f32| {
                    reported_sink
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .push(progress01);
                },
            )
            .expect_err("an empty output must be rejected before any stage runs");
        assert_eq!(err, "stage 'finish': output path must not be empty");
        let reported = reported.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        assert!(reported.is_empty(), "no stage ran, so no progress: {reported:?}");
    }

    #[test]
    fn native_runner_refuses_on_empty_queue_and_single_flight() {
        // Empty queue: `None`, plan dropped uncalled.
        let queue = shared(ExportQueue::new());
        let refused = run_next_in_background_native(
            Arc::clone(&queue),
            Arc::new(native_runner()),
            native_plan(true),
        );
        assert!(refused.is_none(), "no queued job to claim");

        // A job already Running holds the single flight: the native
        // entry point refuses without touching the queued job.
        let mut queue = ExportQueue::new();
        let running = queue.enqueue(settings("render/running.mp4"), "Running");
        let queued = queue.enqueue(settings("render/queued.mp4"), "Queued");
        queue.jobs[0].state = JobState::Running { progress01: 0.5 };
        let queue = shared(queue);

        let refused = run_next_in_background_native(
            Arc::clone(&queue),
            Arc::new(native_runner()),
            native_plan(true),
        );
        assert!(refused.is_none(), "single-flight refusal while running");
        assert_eq!(
            state_of(&queue, running),
            JobState::Running { progress01: 0.5 }
        );
        assert_eq!(state_of(&queue, queued), JobState::Queued);
    }

    #[test]
    fn stage_progress01_weights_renormalise_skip_and_clamp() {
        use NativeExportStage::{Loudness, Mixdown, Mux, Video};
        let approx = |a: f32, b: f32| (a - b).abs() < 1e-6;

        // No loudness: mixdown .10 / video .80 / mux .10 (spec §6).
        let run = [Mixdown, Video, Mux];
        assert!(approx(stage_progress01(0, &run, 0.0), 0.0));
        assert!(approx(stage_progress01(0, &run, 1.0), 0.10));
        assert!(approx(stage_progress01(1, &run, 0.0), 0.10));
        assert!(approx(stage_progress01(1, &run, 0.5), 0.50));
        assert!(approx(stage_progress01(1, &run, 1.0), 0.90));
        assert!(approx(stage_progress01(2, &run, 0.0), 0.90));
        assert!(approx(stage_progress01(2, &run, 1.0), 1.0));
        // Fractions above 1 clamp (spec §13.10).
        assert!(approx(stage_progress01(0, &run, 2.0), 0.10));
        assert!(approx(stage_progress01(2, &run, 5.0), 1.0));
        // Monotonic across stage boundaries in run order.
        let endpoints: Vec<f32> = (0..run.len())
            .map(|index| stage_progress01(index, &run, 1.0))
            .collect();
        assert!(
            endpoints.windows(2).all(|pair| pair[1] >= pair[0]),
            "{endpoints:?}"
        );

        // Mixdown skipped: renormalised over video/mux (.80/.90).
        let run = [Video, Mux];
        assert!(approx(stage_progress01(0, &run, 1.0), 0.80 / 0.90));
        assert!(approx(stage_progress01(1, &run, 0.0), 0.80 / 0.90));
        assert!(approx(stage_progress01(1, &run, 1.0), 1.0));

        // Loudness row (LOUDNORM §6.4 native): 10 / (3+2) / 80 / 5.
        let run = [Mixdown, Loudness, Video, Mux];
        assert!(approx(stage_progress01(1, &run, 1.0), 0.15));
        assert!(approx(stage_progress01(2, &run, 1.0), 0.95));
        assert!(approx(stage_progress01(3, &run, 0.0), 0.95));
        assert!(approx(stage_progress01(3, &run, 1.0), 1.0));

        // Forwarding keeps the job percent monotonic even when a
        // late, out-of-order report arrives (spec §6 guard).
        let run = [Mixdown, Video, Mux];
        let mut last = 0.0_f32;
        let mut seen: Vec<f32> = Vec::new();
        forward_native_progress(&mut last, &run, 2, 1.0, &mut |value: f32| {
            seen.push(value);
        });
        forward_native_progress(&mut last, &run, 0, 0.0, &mut |value: f32| {
            seen.push(value);
        });
        assert_eq!(seen, vec![1.0, 1.0], "reverse-order reports never regress");
    }

    #[test]
    fn native_stage_observer_maps_local_fractions_monotonically_and_shares_cancel() {
        use NativeExportStage::{Loudness, Mixdown, Mux, Video};
        // The observed runners' bare cancel string is this layer's
        // constant (spec §8): equal today, and mapped regardless.
        assert_eq!(
            crate::export::STAGE_CANCELLED_ERROR,
            EXPORT_CANCELLED_ERROR
        );
        assert_eq!(
            stage_error_or_cancelled(crate::export::STAGE_CANCELLED_ERROR.to_string()),
            EXPORT_CANCELLED_ERROR
        );
        assert_eq!(
            stage_error_or_cancelled("stage 'video': ffmpeg not found: /nope".to_string()),
            "stage 'video': ffmpeg not found: /nope",
            "stage-prefixed errors pass through verbatim"
        );

        // Loudness row: weights 10 / 5 / 80 / 5 (sum 1.0). The
        // observer's internal 0.0/0.5/1.0 reports must land at
        // 0.10 / 0.125 / 0.15 overall, and a late out-of-order
        // report must never regress the forwarded percent.
        let run = [Mixdown, Loudness, Video, Mux];
        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen_sink = Arc::clone(&seen);
        let sink = Arc::new(Mutex::new(NativeProgressSink {
            last: 0.0_f32,
            on_progress: move |value: f32| {
                seen_sink
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .push(value);
            },
        }));
        // The observer shares the caller's cancel `Arc` (in
        // `execute_native`, `runner.cancel_flag()`), never a copy.
        let cancelled = Arc::new(AtomicBool::new(false));
        let observer = native_stage_observer(Arc::clone(&cancelled), &run, 1, sink);
        assert!(Arc::ptr_eq(&observer.cancelled, &cancelled));
        assert!(!observer.is_cancelled());
        cancelled.store(true, Ordering::SeqCst);
        assert!(observer.is_cancelled(), "same Arc the runner flips");

        (observer.progress)(0.0);
        (observer.progress)(0.5);
        (observer.progress)(1.0);
        (observer.progress)(0.0);
        let seen = seen.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let approx = |a: f32, b: f32| (a - b).abs() < 1e-6;
        assert_eq!(seen.len(), 4, "{seen:?}");
        assert!(approx(seen[0], 0.10), "{seen:?}");
        assert!(approx(seen[1], 0.125), "{seen:?}");
        assert!(approx(seen[2], 0.15), "{seen:?}");
        assert!(approx(seen[3], 0.15), "monotonic: {seen:?}");
    }

    #[test]
    fn native_plan_from_extractor_tuple_and_stage_selection() {
        // The app-side extractor tuple converts verbatim (spec §4).
        let plan: NativeExportPlan = (
            vec![native_video_clip()],
            vec![native_audio_clip()],
            2.0,
        )
            .into();
        assert_eq!(plan.video_clips, vec![native_video_clip()]);
        assert_eq!(plan.audio_clips, vec![native_audio_clip()]);
        assert_eq!(plan.duration_sec, 2.0);

        use NativeExportStage::{Loudness, Mixdown, Mux, Video};
        assert_eq!(
            native_plan(true).stages_run(true),
            vec![Mixdown, Loudness, Video, Mux]
        );
        assert_eq!(native_plan(true).stages_run(false), vec![Mixdown, Video, Mux]);
        // No audio: mixdown skipped, and loudness has nothing to measure.
        assert_eq!(native_plan(false).stages_run(true), vec![Video, Mux]);
        assert_eq!(native_plan(false).stages_run(false), vec![Video, Mux]);
    }

    #[test]
    fn native_plan_carries_xfade_joins_and_stage_selection_unchanged() {
        // T2462: the 4-tuple From carries joins verbatim; the legacy
        // 3-tuple From and `new` yield empty joins. The pure
        // selection predicate `xfade_joins_active` (what
        // `execute_native`'s video stage branches on) is true only
        // for a slice with a `Some`, and `stages_run` is unchanged
        // by joins — the `'video'` stage runs either way, just with
        // the xfade builder inside it.
        use crate::export::XfadeJoin;
        use crate::transitions::TransitionAlignment;
        let join = XfadeJoin::at_cut(1.0, 0.5, TransitionAlignment::Center, "fade");

        let plan4: NativeExportPlan = (
            vec![native_video_clip(), native_video_clip()],
            Vec::new(),
            4.0,
            vec![Some(join.clone())],
        )
            .into();
        assert_eq!(plan4.xfade_joins, vec![Some(join.clone())]);
        assert!(crate::export::xfade_joins_active(&plan4.xfade_joins));

        let plan3: NativeExportPlan = (
            vec![native_video_clip(), native_video_clip()],
            Vec::new(),
            4.0,
        )
            .into();
        assert!(plan3.xfade_joins.is_empty());
        assert!(!crate::export::xfade_joins_active(&plan3.xfade_joins));
        assert!(native_plan(false).xfade_joins.is_empty());

        // Builder form agrees with the 4-tuple From.
        assert_eq!(
            native_plan(false).with_xfade_joins(vec![Some(join.clone())]).xfade_joins,
            vec![Some(join)]
        );
        // All-`None` joins are inactive (concat path preserved).
        assert!(!crate::export::xfade_joins_active(&[None, None]));

        use NativeExportStage::{Mux, Video};
        assert_eq!(plan4.stages_run(false), vec![Video, Mux]);
        assert_eq!(plan4.stages_run(false), plan3.stages_run(false));
    }

    #[test]
    fn native_plan_carries_burn_in_and_stage_selection_unchanged() {
        // T2534: `new`/both `From` forms yield no burn-in carrier
        // (byte-identical legacy plans); `with_burn_in` /
        // `BurnInPlan::from_enabled` populate it verbatim (style
        // fields copied); and `stages_run`/§6 weights are unchanged
        // by burn-in -- it rides inside stage `'video'` (xfade
        // precedent, the `crate::export` model), unlike the
        // separate `'sei'` stage.
        use NativeExportStage::{Loudness, Mixdown, Mux, Video};
        let approx = |a: f32, b: f32| (a - b).abs() < 1e-6;
        let cue = || crate::captions::CaptionCueView::new(0.0, 1.0, "Hello burn-in", None);
        let style = crate::captions::AssStyle {
            font_name: "Inter".to_string(),
            font_size: 28,
            primary_color: (1, 2, 3),
            outline_width: 4,
            alignment: 8,
            play_res_x: 1280,
            play_res_y: 720,
        };
        let carrier = BurnInPlan::new(vec![cue()], style.clone());

        // Defaults: `new` and the From-tuples carry no burn-in.
        assert_eq!(native_plan(false).burn_in, None);
        assert!(!native_plan(false).burn_in_runs());
        let from_tuple3: NativeExportPlan =
            (vec![native_video_clip()], Vec::new(), 2.0).into();
        let from_tuple4: NativeExportPlan =
            (vec![native_video_clip()], Vec::new(), 2.0, Vec::new()).into();
        assert_eq!(from_tuple3.burn_in, None);
        assert_eq!(from_tuple4.burn_in, None);

        // Builder + enabled-toggle plumbing copy fields verbatim.
        let with = native_plan(true).with_burn_in(Some(carrier.clone()));
        assert_eq!(with.burn_in, Some(carrier.clone()));
        assert!(with.burn_in_runs());
        assert_eq!(native_plan(true).with_burn_in(None).burn_in, None);
        assert_eq!(
            BurnInPlan::from_enabled(false, vec![cue()], style.clone()),
            None
        );
        assert_eq!(
            BurnInPlan::from_enabled(true, vec![cue()], style.clone()),
            Some(carrier.clone())
        );
        // `from_cues`: default style (build_ass-compatible).
        assert_eq!(
            BurnInPlan::from_cues(vec![cue()]).style,
            crate::captions::AssStyle::default()
        );
        let carried = with.burn_in.as_ref().expect("burn-in carrier");
        assert_eq!(carried.style.font_name, "Inter");
        assert_eq!(carried.style.font_size, 28);
        assert_eq!(carried.style.primary_color, (1, 2, 3));
        assert_eq!(carried.style.outline_width, 4);
        assert_eq!(carried.style.alignment, 8);
        assert_eq!(carried.style.play_res_x, 1280);
        assert_eq!(carried.style.play_res_y, 720);
        assert_eq!(carried.cues.len(), 1);
        assert_eq!(carried.cues[0].text, "Hello burn-in");

        // Stage selection identical on/off, both plan rows.
        assert_eq!(with.stages_run(true), vec![Mixdown, Loudness, Video, Mux]);
        assert_eq!(with.stages_run(true), native_plan(true).stages_run(true));
        assert_eq!(
            native_plan(false)
                .with_burn_in(Some(carrier))
                .stages_run(false),
            vec![Video, Mux]
        );
        // Weights identical on/off: the video-only row boundary is
        // the unchanged §6 row (video .80 / mux .10 over .90).
        let run = [Video, Mux];
        assert!(approx(stage_progress01(0, &run, 1.0), 0.80 / 0.90));
        assert!(approx(stage_progress01(1, &run, 0.0), 0.80 / 0.90));
        assert!(approx(stage_progress01(1, &run, 1.0), 1.0));
    }

    #[test]
    fn burn_in_plan_writes_deterministic_ass_sidecar() {
        // T2534: the ASS path is the temp dir's deterministic
        // `captions.ass` (`TempExportDir` naming pattern, like
        // `wav_path()`), and `write_ass_in` materializes
        // `build_ass_with_style` output there (custom style + cue
        // text visible); empty cues write the bare header document.
        let temp =
            crate::export::TempExportDir::create("burn-in-test").expect("temp dir");
        let style = crate::captions::AssStyle {
            font_name: "Inter".to_string(),
            ..crate::captions::AssStyle::default()
        };
        let plan = BurnInPlan::new(
            vec![crate::captions::CaptionCueView::new(
                0.0,
                1.0,
                "Hello burn-in",
                None,
            )],
            style,
        );
        assert_eq!(plan.ass_path_in(&temp), temp.path().join("captions.ass"));
        let path = plan.write_ass_in(&temp).expect("ASS sidecar writes");
        assert_eq!(path, temp.path().join("captions.ass"));
        let text = std::fs::read_to_string(&path).expect("sidecar reads");
        assert!(text.contains("Hello burn-in"), "{text}");
        assert!(text.contains("Inter"), "{text}");
        assert!(text.contains("[Script Info]"), "{text}");

        let empty = BurnInPlan::from_cues(Vec::new());
        let path = empty.write_ass_in(&temp).expect("empty ASS writes");
        let text = std::fs::read_to_string(&path).expect("sidecar reads");
        assert!(text.contains("[Script Info]"), "{text}");
        assert!(text.contains("[Events]"), "{text}");
    }

    #[test]
    fn native_burn_in_without_subtitles_filter_fails_before_stages_and_preserves_output() {
        // T2534 probe gate: a burn-in plan against a missing ffmpeg
        // fails the `subtitles` probe with the exact named error
        // before any stage (the audio plan would otherwise fail at
        // `'mixdown'`), and the sentinel output is untouched.
        let output = native_sentinel_output("burnin");
        let mut queue = ExportQueue::new();
        let id = queue.enqueue(settings(&output.to_string_lossy()), "Native");
        let queue = shared(queue);
        let runner = Arc::new(native_runner());
        let plan = native_plan(true).with_burn_in(Some(BurnInPlan::from_cues(vec![
            crate::captions::CaptionCueView::new(0.0, 1.0, "Hello", None),
        ])));

        let handle = run_next_in_background_native(
            Arc::clone(&queue),
            Arc::clone(&runner),
            plan,
        )
        .expect("a queued job was claimed");
        assert_eq!(handle.join().expect("runner thread"), id);

        match state_of(&queue, id) {
            JobState::Failed { error } => assert_eq!(
                error,
                "stage 'extract': caption burn-in unavailable (ffmpeg has no \
                 'subtitles' filter)"
            ),
            other => panic!("expected Failed at burn-in probe, got {other:?}"),
        }
        assert_eq!(
            std::fs::read(&output).expect("sentinel output still reads"),
            b"previous good export",
            "failed native export must not touch the previous output"
        );
        let _ = std::fs::remove_file(&output);
    }

    #[test]
    fn native_burn_in_with_xfade_joins_without_subtitles_filter_fails_before_stages() {
        // T2561 (flips the T2534 hard-fail): burn-in with active
        // xfade joins no longer hard-fails named at `'video'` --
        // the T2551 combined observed xfade runner covers it --
        // but the `subtitles` probe gate still fires before any
        // stage regardless of xfade/concat selection: a burn-in
        // plan against a missing ffmpeg fails the probe with the
        // exact named error (the audio plan would otherwise fail
        // at `'mixdown'`), and the sentinel output is untouched.
        use crate::export::XfadeJoin;
        use crate::transitions::TransitionAlignment;
        let output = native_sentinel_output("burnin-xfade");
        let mut queue = ExportQueue::new();
        let id = queue.enqueue(settings(&output.to_string_lossy()), "Native");
        let queue = shared(queue);
        let runner = Arc::new(native_runner());
        let join = XfadeJoin::at_cut(1.0, 0.5, TransitionAlignment::Center, "fade");
        let plan = native_plan(true)
            .with_xfade_joins(vec![Some(join)])
            .with_burn_in(Some(BurnInPlan::from_cues(vec![
                crate::captions::CaptionCueView::new(0.0, 1.0, "Hello", None),
            ])));

        let handle = run_next_in_background_native(
            Arc::clone(&queue),
            Arc::clone(&runner),
            plan,
        )
        .expect("a queued job was claimed");
        assert_eq!(handle.join().expect("runner thread"), id);

        match state_of(&queue, id) {
            JobState::Failed { error } => assert_eq!(
                error,
                "stage 'extract': caption burn-in unavailable (ffmpeg has no \
                 'subtitles' filter)"
            ),
            other => panic!("expected Failed at burn-in probe, got {other:?}"),
        }
        assert_eq!(
            std::fs::read(&output).expect("sentinel output still reads"),
            b"previous good export",
            "failed native export must not touch the previous output"
        );
        let _ = std::fs::remove_file(&output);
    }

    #[test]
    fn native_plan_carries_lut_and_stage_selection_unchanged() {
        // T2548: `new`/both `From` forms yield no LUT carrier
        // (byte-identical legacy plans); `with_lut` populates it
        // verbatim (path + intensity copied); and
        // `stages_run`/§6 weights are unchanged by a LUT -- it
        // rides inside stage `'video'` (burn-in precedent),
        // unlike the separate `'sei'` stage.
        use NativeExportStage::{Loudness, Mixdown, Mux, Video};
        let approx = |a: f32, b: f32| (a - b).abs() < 1e-6;
        let carrier = LutPlan::new(PathBuf::from("look.cube"), 1.0);

        // Defaults: `new` and the From-tuples carry no LUT.
        assert_eq!(native_plan(false).lut, None);
        assert!(!native_plan(false).lut_runs());
        let from_tuple3: NativeExportPlan =
            (vec![native_video_clip()], Vec::new(), 2.0).into();
        let from_tuple4: NativeExportPlan =
            (vec![native_video_clip()], Vec::new(), 2.0, Vec::new()).into();
        assert_eq!(from_tuple3.lut, None);
        assert_eq!(from_tuple4.lut, None);

        // Builder plumbing copies fields verbatim.
        let with = native_plan(true).with_lut(Some(carrier.clone()));
        assert_eq!(with.lut, Some(carrier.clone()));
        assert!(with.lut_runs());
        assert_eq!(native_plan(true).with_lut(None).lut, None);
        let carried = with.lut.as_ref().expect("lut carrier");
        assert_eq!(carried.lut_path, PathBuf::from("look.cube"));
        assert_eq!(carried.intensity, 1.0);

        // Stage selection identical on/off, both plan rows.
        assert_eq!(with.stages_run(true), vec![Mixdown, Loudness, Video, Mux]);
        assert_eq!(with.stages_run(true), native_plan(true).stages_run(true));
        assert_eq!(
            native_plan(false).with_lut(Some(carrier)).stages_run(false),
            vec![Video, Mux]
        );
        // Weights identical on/off: the video-only row boundary is
        // the unchanged §6 row (video .80 / mux .10 over .90).
        let run = [Video, Mux];
        assert!(approx(stage_progress01(0, &run, 1.0), 0.80 / 0.90));
        assert!(approx(stage_progress01(1, &run, 0.0), 0.80 / 0.90));
        assert!(approx(stage_progress01(1, &run, 1.0), 1.0));
    }

    #[test]
    fn native_plan_and_runner_carry_loudness_target_and_stage_selection_unchanged() {
        // T2723: `new`/both `From` forms carry no loudness target
        // (None = the runner's, then legacy, defaults at the apply
        // call site); `with_loudness_target` copies both legs
        // verbatim; and `stages_run` is unchanged -- the target only
        // retargets stage `'loudness'` when it already runs. The
        // runner's own storage mirrors the loudnorm-bool precedent
        // (private fields, setter + builder + getters, None by
        // default so the legacy argv is byte-identical).
        use NativeExportStage::{Loudness, Mixdown, Mux, Video};

        assert_eq!(native_plan(true).loudness_target_lufs, None);
        assert_eq!(native_plan(true).loudness_true_peak, None);
        let from_tuple3: NativeExportPlan =
            (vec![native_video_clip()], Vec::new(), 2.0).into();
        let from_tuple4: NativeExportPlan =
            (vec![native_video_clip()], Vec::new(), 2.0, Vec::new()).into();
        assert_eq!(from_tuple3.loudness_target_lufs, None);
        assert_eq!(from_tuple4.loudness_true_peak, None);

        let with = native_plan(true).with_loudness_target(Some(-14.0), Some(-1.0));
        assert_eq!(with.loudness_target_lufs, Some(-14.0));
        assert_eq!(with.loudness_true_peak, Some(-1.0));
        let cleared = with.clone().with_loudness_target(None, None);
        assert_eq!(cleared.loudness_target_lufs, None);
        assert_eq!(cleared.loudness_true_peak, None);
        // One-legged carriers stay one-legged (per-leg fallback).
        let half = native_plan(true).with_loudness_target(Some(-14.0), None);
        assert_eq!(half.loudness_target_lufs, Some(-14.0));
        assert_eq!(half.loudness_true_peak, None);

        assert_eq!(with.stages_run(true), vec![Mixdown, Loudness, Video, Mux]);
        assert_eq!(with.stages_run(true), native_plan(true).stages_run(true));
        assert_eq!(
            native_plan(false)
                .with_loudness_target(Some(-14.0), Some(-1.0))
                .stages_run(false),
            vec![Video, Mux]
        );

        // Runner storage: defaults None, setter and builder agree.
        let runner = ExportRunner::new(ExportRunnerConfig::default());
        assert_eq!(runner.loudness_target_lufs(), None);
        assert_eq!(runner.loudness_true_peak(), None);
        let runner = runner.with_loudness_target(Some(-14.0), Some(-1.0));
        assert_eq!(runner.loudness_target_lufs(), Some(-14.0));
        assert_eq!(runner.loudness_true_peak(), Some(-1.0));
        let mut runner2 = ExportRunner::new(ExportRunnerConfig::default());
        runner2.set_loudness_target(Some(-23.0), None);
        assert_eq!(runner2.loudness_target_lufs(), Some(-23.0));
        assert_eq!(runner2.loudness_true_peak(), None);
        // The legacy defaults the None legs resolve to at the call
        // sites are the editor-core constants.
        assert_eq!(editor_core::audio_probe::DEFAULT_LOUDNORM_TARGET_LUFS, -16.0);
        assert_eq!(editor_core::audio_probe::DEFAULT_LOUDNORM_TRUE_PEAK_DBTP, -1.5);
    }

    #[test]
    fn native_plan_carries_caption_track_id_sanitized_and_stage_selection_unchanged() {
        // T3075: `new`/both `From` forms carry no frozen caption
        // track (`None`, the legacy all-tracks pick);
        // `with_caption_track_id` sanitizes (trim / cap at
        // `MAX_CAPTION_TRACK_FILTER_LEN` chars / empty-blank ->
        // `None`, the panel-filter rule); and `stages_run` is
        // unchanged -- the carrier is frozen-pick metadata only
        // (burn-in precedent), re-picking no cues (`BurnInPlan`
        // unchanged, cues pre-picked app-side).
        use NativeExportStage::{Loudness, Mixdown, Mux, Video};

        assert_eq!(native_plan(true).caption_track_id, None);
        assert_eq!(native_plan(false).caption_track_id, None);
        let from_tuple3: NativeExportPlan =
            (vec![native_video_clip()], Vec::new(), 2.0).into();
        let from_tuple4: NativeExportPlan =
            (vec![native_video_clip()], Vec::new(), 2.0, Vec::new()).into();
        assert_eq!(from_tuple3.caption_track_id, None);
        assert_eq!(from_tuple4.caption_track_id, None);

        // Setter sanitize: trim, interior preserved verbatim.
        let with = native_plan(true)
            .with_caption_track_id(Some("  es  ".to_string()));
        assert_eq!(with.caption_track_id, Some("es".to_string()));
        assert_eq!(
            native_plan(true)
                .with_caption_track_id(Some("es-2".to_string()))
                .caption_track_id,
            Some("es-2".to_string())
        );
        assert_eq!(
            native_plan(true)
                .with_caption_track_id(Some("a b".to_string()))
                .caption_track_id,
            Some("a b".to_string()),
            "interior whitespace is preserved (exact matching)"
        );
        // Empty/blank/`None` all collapse to the all-tracks pick;
        // `None` also clears a previously frozen pick.
        for blank in [None, Some(String::new()), Some("   ".to_string())] {
            assert_eq!(
                native_plan(true).with_caption_track_id(blank.clone()).caption_track_id,
                None,
                "{blank:?} sanitizes to None"
            );
            assert_eq!(
                with.clone().with_caption_track_id(blank).caption_track_id,
                None,
                "blank pick clears a frozen track"
            );
        }
        // Cap: counted in chars (not bytes), after trimming.
        let long = format!("  {}  ", "é".repeat(100));
        let capped = native_plan(true).with_caption_track_id(Some(long));
        let capped_id = capped.caption_track_id.clone().expect("capped id stored");
        assert_eq!(
            capped_id.chars().count(),
            crate::captions::MAX_CAPTION_TRACK_FILTER_LEN
        );
        assert_eq!(capped_id, "é".repeat(crate::captions::MAX_CAPTION_TRACK_FILTER_LEN));
        // The free helper (the builder's sanitize core) agrees.
        assert_eq!(sanitize_caption_track_id(Some("  fr ")), Some("fr".to_string()));
        assert_eq!(sanitize_caption_track_id(Some("  ")), None);
        assert_eq!(sanitize_caption_track_id(None), None);

        // Stage selection identical on/off, both plan rows.
        assert_eq!(with.stages_run(true), vec![Mixdown, Loudness, Video, Mux]);
        assert_eq!(with.stages_run(true), native_plan(true).stages_run(true));
        assert_eq!(
            native_plan(false)
                .with_caption_track_id(Some("es".to_string()))
                .stages_run(false),
            vec![Video, Mux]
        );

        // Coexists with the (unchanged) burn-in carrier: cues stay
        // pre-picked verbatim alongside the frozen track id.
        let cue = crate::captions::CaptionCueView::new(0.0, 1.0, "Hola", None);
        let both = native_plan(true)
            .with_caption_track_id(Some("es".to_string()))
            .with_burn_in(Some(BurnInPlan::from_cues(vec![cue])));
        assert_eq!(both.caption_track_id, Some("es".to_string()));
        assert_eq!(both.burn_in.expect("burn-in carrier").cues.len(), 1);
    }

    #[test]
    fn native_plan_loudness_target_is_recorded_on_claimed_job() {
        // T2723: `run_next_in_background_native` copies a
        // plan-carried target onto the claimed job at claim time
        // (before the worker spawns), so it persists for the next
        // snapshot / queued re-export. The missing-ffmpeg run then
        // fails at `'mixdown'` as usual; only the recording is
        // asserted here.
        let output = native_sentinel_output("loudness-target-claim");
        let mut queue = ExportQueue::new();
        let id = queue.enqueue(settings(&output.to_string_lossy()), "Native");
        let queue = shared(queue);
        let runner = Arc::new(native_runner());
        let plan =
            native_plan(true).with_loudness_target(Some(-14.0), Some(-1.0));

        let handle = run_next_in_background_native(
            Arc::clone(&queue),
            Arc::clone(&runner),
            plan,
        )
        .expect("a queued job was claimed");
        assert_eq!(
            job_loudness_target(&lock(&queue), id),
            Some((Some(-14.0), Some(-1.0))),
            "plan target recorded on the job at claim time"
        );
        assert_eq!(handle.join().expect("runner thread"), id);
        assert_eq!(
            job_loudness_target(&lock(&queue), id),
            Some((Some(-14.0), Some(-1.0))),
            "recorded target survives the terminal write-back"
        );
        let _ = std::fs::remove_file(&output);
    }

    #[test]
    fn native_plan_caption_track_id_is_recorded_on_claimed_job() {
        // T3075: `run_next_in_background_native` copies a
        // plan-carried single-track pick onto the claimed job at
        // claim time (before the worker spawns, the T2723
        // loudness precedent), so it persists for the next
        // snapshot / queued re-export. A track-less plan leaves
        // the job unrecorded (legacy live-panel fallback on
        // drain; the frozen all-tracks intent is recorded via
        // the queue setter at enqueue, never clobbered here).
        // The missing-ffmpeg runs then fail at `'mixdown'` as
        // usual; only the recording is asserted here.
        let output = native_sentinel_output("caption-track-claim");
        let mut queue = ExportQueue::new();
        let plain_id = queue.enqueue(settings(&output.to_string_lossy()), "Plain");
        let tracked_id = queue.enqueue(settings(&output.to_string_lossy()), "Tracked");
        let queue = shared(queue);
        let runner = Arc::new(native_runner());

        let handle = run_next_in_background_native(
            Arc::clone(&queue),
            Arc::clone(&runner),
            native_plan(true),
        )
        .expect("a queued job was claimed");
        assert_eq!(handle.join().expect("runner thread"), plain_id);
        assert_eq!(
            job_caption_track_pick(&lock(&queue), plain_id),
            None,
            "track-less plan leaves the job unrecorded"
        );

        let plan = native_plan(true).with_caption_track_id(Some("  es  ".to_string()));
        let handle = run_next_in_background_native(
            Arc::clone(&queue),
            Arc::clone(&runner),
            plan,
        )
        .expect("the second queued job was claimed");
        assert_eq!(
            job_caption_track_pick(&lock(&queue), tracked_id),
            Some(Some("es".to_string())),
            "plan pick recorded (sanitized) on the job at claim time"
        );
        assert_eq!(handle.join().expect("runner thread"), tracked_id);
        assert_eq!(
            job_caption_track_pick(&lock(&queue), tracked_id),
            Some(Some("es".to_string())),
            "recorded pick survives the terminal write-back"
        );
        let _ = std::fs::remove_file(&output);
    }

    #[test]
    fn native_lut_without_lut3d_filter_fails_before_stages_and_preserves_output() {
        // T2548 probe gate: a full-strength LUT plan against a
        // missing ffmpeg fails the `lut3d` probe with the exact
        // named error before any stage (the audio plan would
        // otherwise fail at `'mixdown'`), and the sentinel output
        // is untouched. `native_runner()`'s fake program path is
        // the burn-in probe test's pattern.
        let output = native_sentinel_output("lut");
        let mut queue = ExportQueue::new();
        let id = queue.enqueue(settings(&output.to_string_lossy()), "Native");
        let queue = shared(queue);
        let runner = Arc::new(native_runner());
        let plan = native_plan(true)
            .with_lut(Some(LutPlan::new(PathBuf::from("look.cube"), 1.0)));

        let handle = run_next_in_background_native(
            Arc::clone(&queue),
            Arc::clone(&runner),
            plan,
        )
        .expect("a queued job was claimed");
        assert_eq!(handle.join().expect("runner thread"), id);

        match state_of(&queue, id) {
            JobState::Failed { error } => assert_eq!(
                error,
                "stage 'video': lut3d unavailable (ffmpeg has no 'lut3d' filter)"
            ),
            other => panic!("expected Failed at lut3d probe, got {other:?}"),
        }
        assert_eq!(
            std::fs::read(&output).expect("sentinel output still reads"),
            b"previous good export",
            "failed native export must not touch the previous output"
        );
        let _ = std::fs::remove_file(&output);
    }

    #[test]
    fn native_lut_with_xfade_joins_without_lut3d_filter_fails_before_stages() {
        // T2561 (flips the T2548 hard-fail): LUT with active xfade
        // joins no longer hard-fails named at `'video'` -- the
        // T2551 combined observed xfade runner covers it -- but
        // the `lut3d` probe gate still fires before any stage:
        // a full-strength LUT plan against a missing ffmpeg fails
        // the probe with the exact named error (the audio plan
        // would otherwise fail at `'mixdown'`), and the sentinel
        // output is untouched.
        use crate::export::XfadeJoin;
        use crate::transitions::TransitionAlignment;
        let output = native_sentinel_output("lut-xfade");
        let mut queue = ExportQueue::new();
        let id = queue.enqueue(settings(&output.to_string_lossy()), "Native");
        let queue = shared(queue);
        let runner = Arc::new(native_runner());
        let join = XfadeJoin::at_cut(1.0, 0.5, TransitionAlignment::Center, "fade");
        let plan = native_plan(true)
            .with_xfade_joins(vec![Some(join)])
            .with_lut(Some(LutPlan::new(PathBuf::from("look.cube"), 1.0)));

        let handle = run_next_in_background_native(
            Arc::clone(&queue),
            Arc::clone(&runner),
            plan,
        )
        .expect("a queued job was claimed");
        assert_eq!(handle.join().expect("runner thread"), id);

        match state_of(&queue, id) {
            JobState::Failed { error } => assert_eq!(
                error,
                "stage 'video': lut3d unavailable (ffmpeg has no 'lut3d' filter)"
            ),
            other => panic!("expected Failed at lut3d probe, got {other:?}"),
        }
        assert_eq!(
            std::fs::read(&output).expect("sentinel output still reads"),
            b"previous good export",
            "failed native export must not touch the previous output"
        );
        let _ = std::fs::remove_file(&output);
    }

    #[test]
    fn native_burn_in_and_lut_with_xfade_probe_gates_subtitles_first() {
        // T2561 combined flip: xfade+burn-in+LUT against a missing
        // ffmpeg reaches neither hard-fail (both gates are gone);
        // the burn-in `subtitles` probe -- validated first, before
        // the LUT block and before any stage -- is the error that
        // surfaces. (The lut-before-subtitles splice order inside
        // the one xfade graph is pinned by the `crate::export`
        // builder tests from T2551.)
        use crate::export::XfadeJoin;
        use crate::transitions::TransitionAlignment;
        let output = native_sentinel_output("lut-burnin-xfade");
        let mut queue = ExportQueue::new();
        let id = queue.enqueue(settings(&output.to_string_lossy()), "Native");
        let queue = shared(queue);
        let runner = Arc::new(native_runner());
        let join = XfadeJoin::at_cut(1.0, 0.5, TransitionAlignment::Center, "fade");
        let plan = native_plan(true)
            .with_xfade_joins(vec![Some(join)])
            .with_burn_in(Some(BurnInPlan::from_cues(vec![
                crate::captions::CaptionCueView::new(0.0, 1.0, "Hello", None),
            ])))
            .with_lut(Some(LutPlan::new(PathBuf::from("look.cube"), 1.0)));

        let handle = run_next_in_background_native(
            Arc::clone(&queue),
            Arc::clone(&runner),
            plan,
        )
        .expect("a queued job was claimed");
        assert_eq!(handle.join().expect("runner thread"), id);

        match state_of(&queue, id) {
            JobState::Failed { error } => assert_eq!(
                error,
                "stage 'extract': caption burn-in unavailable (ffmpeg has no \
                 'subtitles' filter)"
            ),
            other => panic!("expected Failed at burn-in probe, got {other:?}"),
        }
        assert_eq!(
            std::fs::read(&output).expect("sentinel output still reads"),
            b"previous good export",
            "failed native export must not touch the previous output"
        );
        let _ = std::fs::remove_file(&output);
    }

    #[test]
    fn native_lut_partial_intensity_fails_named_before_stages() {
        // T2548: a partial intensity cannot be expressed by a
        // single `lut3d` segment (`crate::color` honest error);
        // it hard-fails named at `'video'` before any stage --
        // never silently rounded to full strength or dropped --
        // and the sentinel output is untouched.
        let output = native_sentinel_output("lut-partial");
        let mut queue = ExportQueue::new();
        let id = queue.enqueue(settings(&output.to_string_lossy()), "Native");
        let queue = shared(queue);
        let plan = native_plan(true)
            .with_lut(Some(LutPlan::new(PathBuf::from("look.cube"), 0.5)));

        let handle = run_next_in_background_native(
            Arc::clone(&queue),
            Arc::new(native_runner()),
            plan,
        )
        .expect("a queued job was claimed");
        assert_eq!(handle.join().expect("runner thread"), id);

        match state_of(&queue, id) {
            JobState::Failed { error } => assert_eq!(
                error,
                "stage 'video': partial LUT intensity requires blend path"
            ),
            other => panic!("expected Failed at stage 'video', got {other:?}"),
        }
        assert_eq!(
            std::fs::read(&output).expect("sentinel output still reads"),
            b"previous good export",
            "failed native export must not touch the previous output"
        );
        let _ = std::fs::remove_file(&output);
    }

    #[test]
    fn native_video_runner_kind_selection_matrix_table() {
        // T2748: the pure stage-'video' selection matrix over
        // (xfade_active, has_lut_segment, has_burn_in, has_masks,
        // has_hsl_sectors). Sector rows collapse burn-in into the
        // observed twins' `Option`; every sector-free row is the
        // pre-T2748 selection verbatim; sectors + a resolved LUT
        // segment is the named unsupported row.
        use NativeVideoRunnerKind::*;
        let cases: &[NativeVideoRunnerKindCase] = &[
            // Legacy concat rows (no sectors).
            (false, false, false, false, false, ConcatPlain),
            (false, false, true, false, false, ConcatBurnin),
            (false, true, false, false, false, ConcatLutBurnin),
            (false, true, true, false, false, ConcatLutBurnin),
            (false, false, false, true, false, ConcatMasks),
            (false, false, true, true, false, ConcatMasksBurnin),
            (false, true, false, true, false, ConcatMasksLutBurnin),
            (false, true, true, true, false, ConcatMasksLutBurnin),
            // Legacy xfade rows (LUT-or-burn-in collapses).
            (true, false, false, false, false, XfadePlain),
            (true, false, true, false, false, XfadeLutBurnin),
            (true, true, false, false, false, XfadeLutBurnin),
            (true, true, true, false, false, XfadeLutBurnin),
            (true, false, false, true, false, XfadeMasks),
            (true, false, true, true, false, XfadeMasksLutBurnin),
            (true, true, false, true, false, XfadeMasksLutBurnin),
            (true, true, true, true, false, XfadeMasksLutBurnin),
            // Sector rows (burn-in is the twins' `Option`).
            (false, false, false, false, true, ConcatHslSectorsBurnin),
            (false, false, true, false, true, ConcatHslSectorsBurnin),
            (false, false, false, true, true, ConcatMasksHslSectorsBurnin),
            (false, false, true, true, true, ConcatMasksHslSectorsBurnin),
            (true, false, false, false, true, XfadeHslSectorsBurnin),
            (true, false, true, false, true, XfadeHslSectorsBurnin),
            (true, false, false, true, true, XfadeMasksHslSectorsBurnin),
            (true, false, true, true, true, XfadeMasksHslSectorsBurnin),
            // Sectors + resolved queue LUT: unsupported on every
            // xfade/burn-in/masks combination.
            (false, true, false, false, true, HslSectorsWithLutUnsupported),
            (false, true, true, true, true, HslSectorsWithLutUnsupported),
            (true, true, false, true, true, HslSectorsWithLutUnsupported),
            (true, true, true, false, true, HslSectorsWithLutUnsupported),
        ];
        for &(xfade, lut, burnin, masks, sectors, expected) in cases {
            assert_eq!(
                native_video_runner_kind(xfade, lut, burnin, masks, sectors),
                expected,
                "xfade={xfade} lut={lut} burnin={burnin} masks={masks} sectors={sectors}"
            );
        }
        // The sector leg is fed by the same predicate the builders
        // key on: a fabricated non-identity spec selects a sector
        // row, absent/identity specs keep the legacy row.
        let mut sector_clip = native_video_clip();
        let sectors = crate::color::HslSectors {
            hue: [120.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            ..Default::default()
        };
        sector_clip.hsl_sectors = Some(sectors);
        assert!(crate::export::clip_uses_hsl_sectors(&sector_clip));
        assert_eq!(
            native_video_runner_kind(
                false,
                false,
                false,
                false,
                crate::export::clip_uses_hsl_sectors(&sector_clip)
            ),
            ConcatHslSectorsBurnin
        );
        let mut identity_clip = native_video_clip();
        identity_clip.hsl_sectors = Some(crate::color::HslSectors::default());
        assert!(!crate::export::clip_uses_hsl_sectors(&identity_clip));
        assert_eq!(
            native_video_runner_kind(
                false,
                false,
                false,
                false,
                crate::export::clip_uses_hsl_sectors(&identity_clip)
            ),
            ConcatPlain
        );
    }

    #[test]
    fn resolve_native_loudness_target_precedence_per_leg() {
        // T2723/T2748 verification: plan wins over runner per leg,
        // each leg independently falls back to the other carrier
        // and then to the legacy editor-core defaults -- never a
        // derived `0.0`.
        assert_eq!(
            resolve_native_loudness_target(
                Some(-14.0),
                Some(-1.0),
                Some(-23.0),
                Some(-3.0)
            ),
            (-14.0, -1.0)
        );
        assert_eq!(
            resolve_native_loudness_target(None, None, Some(-23.0), Some(-3.0)),
            (-23.0, -3.0)
        );
        assert_eq!(
            resolve_native_loudness_target(Some(-14.0), None, Some(-23.0), Some(-3.0)),
            (-14.0, -3.0)
        );
        assert_eq!(
            resolve_native_loudness_target(None, Some(-1.0), Some(-23.0), None),
            (-23.0, -1.0)
        );
        assert_eq!(
            resolve_native_loudness_target(None, None, None, None),
            (
                editor_core::audio_probe::DEFAULT_LOUDNORM_TARGET_LUFS,
                editor_core::audio_probe::DEFAULT_LOUDNORM_TRUE_PEAK_DBTP,
            )
        );
        assert_eq!(
            resolve_native_loudness_target(None, None, None, None),
            (-16.0, -1.5)
        );
    }

    #[test]
    fn native_hsl_sectors_without_lut3d_filter_fails_before_stages_and_preserves_output() {
        // T2748: a fabricated non-identity sector spec reaches the
        // sector `lut3d` probe gate in `execute_native` pre-stage
        // validation -- it does NOT fall through to a plain
        // observed runner, which would reject it by name
        // (`clips[0].hsl_sectors requires an hsl_sectors temp
        // directory`). The audio plan would otherwise fail at
        // `'mixdown'` against the missing ffmpeg, so the probe
        // error pins the gate's before-any-stage position (the
        // T2548 LUT-gate test pattern), and the sentinel output
        // is untouched. (Runner selection itself -- sector twin
        // vs legacy -- is pinned by
        // `native_video_runner_kind_selection_matrix_table`.)
        let output = native_sentinel_output("hsl-sectors");
        let mut queue = ExportQueue::new();
        let id = queue.enqueue(settings(&output.to_string_lossy()), "Native");
        let queue = shared(queue);
        let runner = Arc::new(native_runner());
        let mut clip = native_video_clip();
        let sectors = crate::color::HslSectors {
            saturation: [0.0, 0.5, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            ..Default::default()
        };
        clip.hsl_sectors = Some(sectors);
        assert!(crate::export::clip_uses_hsl_sectors(&clip));
        let plan = NativeExportPlan::new(vec![clip], vec![native_audio_clip()], 2.0);

        let handle = run_next_in_background_native(
            Arc::clone(&queue),
            Arc::clone(&runner),
            plan,
        )
        .expect("a queued job was claimed");
        assert_eq!(handle.join().expect("runner thread"), id);

        match state_of(&queue, id) {
            JobState::Failed { error } => assert_eq!(
                error,
                "stage 'video': lut3d unavailable (ffmpeg has no 'lut3d' filter)"
            ),
            other => panic!("expected Failed at sector lut3d probe, got {other:?}"),
        }
        assert_eq!(
            std::fs::read(&output).expect("sentinel output still reads"),
            b"previous good export",
            "failed native export must not touch the previous output"
        );
        let _ = std::fs::remove_file(&output);
    }

    #[test]
    fn native_hsl_sectors_with_lut_rejected_by_name_before_stages() {
        // T2748: non-identity sectors + a resolved full-strength
        // queue LUT segment reject by name in pre-stage validation
        // (before the `lut3d` probe and any stage) -- the sector
        // builders carry no queue-level `lut3d` segment, so
        // selecting a sector runner would silently drop the LUT
        // (and vice versa). The sentinel output is untouched.
        let output = native_sentinel_output("hsl-sectors-lut");
        let mut queue = ExportQueue::new();
        let id = queue.enqueue(settings(&output.to_string_lossy()), "Native");
        let queue = shared(queue);
        let runner = Arc::new(native_runner());
        let mut clip = native_video_clip();
        let sectors = crate::color::HslSectors {
            hue: [0.0, 0.0, -30.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            ..Default::default()
        };
        clip.hsl_sectors = Some(sectors);
        let plan = NativeExportPlan::new(vec![clip], vec![native_audio_clip()], 2.0)
            .with_lut(Some(LutPlan::new(PathBuf::from("look.cube"), 1.0)));

        let handle = run_next_in_background_native(
            Arc::clone(&queue),
            Arc::clone(&runner),
            plan,
        )
        .expect("a queued job was claimed");
        assert_eq!(handle.join().expect("runner thread"), id);

        match state_of(&queue, id) {
            JobState::Failed { error } => assert_eq!(
                error,
                "stage 'video': per-sector HSL (hsl_sectors) cannot be combined \
                 with a queue LUT yet: the sector builders carry no queue-level \
                 lut3d segment (remove the LUT or the per-sector HSL adjustments)"
            ),
            other => panic!("expected Failed at sectors+LUT reject, got {other:?}"),
        }
        assert_eq!(
            std::fs::read(&output).expect("sentinel output still reads"),
            b"previous good export",
            "failed native export must not touch the previous output"
        );
        let _ = std::fs::remove_file(&output);
    }

    #[test]
    fn native_sei_stage_selection_and_weights() {
        use NativeExportStage::{Loudness, Mixdown, Mux, Sei, Video};
        let approx = |a: f32, b: f32| (a - b).abs() < 1e-6;
        let schedule = |pairs: &[(u64, crate::captions::Cc608Pair)]| {
            Some(pairs.iter().copied().collect::<BTreeMap<_, _>>())
        };

        // The From-tuple conversion yields no schedule (stage
        // dormant until the app threads one in -- the documented
        // follow-up), and `new` agrees.
        let from_tuple: NativeExportPlan = (
            vec![native_video_clip()],
            vec![native_audio_clip()],
            2.0,
        )
            .into();
        assert_eq!(from_tuple.sei_schedule, None);
        assert!(!from_tuple.sei_runs());
        assert_eq!(
            from_tuple.stages_run(true),
            vec![Mixdown, Loudness, Video, Mux]
        );

        // 'sei' runs after 'mux' iff the schedule is non-empty;
        // None and empty are both the byte-identical no-op gate.
        let with = |sei_schedule| {
            native_plan(true).with_sei_schedule(sei_schedule)
        };
        assert_eq!(
            with(schedule(&[(0, (0x94, 0x2c))])).stages_run(true),
            vec![Mixdown, Loudness, Video, Mux, Sei]
        );
        assert_eq!(
            with(Some(BTreeMap::new())).stages_run(true),
            vec![Mixdown, Loudness, Video, Mux]
        );
        assert_eq!(with(None).stages_run(true), vec![Mixdown, Loudness, Video, Mux]);
        // Video-only plans thread it the same way.
        assert_eq!(
            native_plan(false)
                .with_sei_schedule(schedule(&[(3, (0x94, 0x2c))]))
                .stages_run(false),
            vec![Video, Mux, Sei]
        );

        // Weights: sei takes half the mux slice (carved from mux
        // only). Video-only with sei, no loudness: video .80 /
        // mux .05 / sei .05, renormalised over .90 -- the video
        // boundary is unchanged from the no-sei row.
        let run = [Video, Mux, Sei];
        assert!(approx(stage_progress01(0, &run, 1.0), 0.80 / 0.90));
        assert!(approx(stage_progress01(1, &run, 0.0), 0.80 / 0.90));
        assert!(approx(stage_progress01(1, &run, 1.0), 0.85 / 0.90));
        assert!(approx(stage_progress01(2, &run, 0.0), 0.85 / 0.90));
        assert!(approx(stage_progress01(2, &run, 1.0), 1.0));
        // Loudness row with sei: mux slice is 5%, so mux/sei carry
        // 2.5% each and the row still sums to exactly 100%:
        // .10 / .05 / .80 / .025 / .025.
        let run = [Mixdown, Loudness, Video, Mux, Sei];
        assert!(approx(stage_progress01(3, &run, 1.0), 0.975));
        assert!(approx(stage_progress01(4, &run, 0.0), 0.975));
        assert!(approx(stage_progress01(4, &run, 1.0), 1.0));
        // Monotonic across the mux -> sei boundary.
        let mut last = 0.0_f32;
        let mut seen: Vec<f32> = Vec::new();
        for index in 0..run.len() {
            forward_native_progress(&mut last, &run, index, 1.0, &mut |value: f32| {
                seen.push(value);
            });
        }
        assert!(
            seen.windows(2).all(|pair| pair[1] >= pair[0]),
            "{seen:?}"
        );
        assert!(approx(*seen.last().expect("reports"), 1.0));
    }

    #[test]
    fn export_settings_snapshot_carries_sei_embed_and_defaults_old_json() {
        // The flag round-trips through the persisted shadow DTO.
        let mut settings = settings("out.mp4");
        settings.sei_embed = true;
        let snapshot = ExportSettingsSnapshot::from_settings(&settings);
        assert!(snapshot.sei_embed);
        assert!(snapshot.to_settings().expect("round trip").sei_embed);

        // Snapshots written before the field existed load as false
        // (compatible `#[serde(default)]` extension).
        let old: ExportSettingsSnapshot = serde_json::from_str(
            "{\"output_path\":\"x.mp4\",\"width\":1280,\"height\":720,\"fps\":30.0,\
             \"video_bitrate_kbps\":5000,\"audio_bitrate_kbps\":192,\"format\":\"mp4\"}",
        )
        .expect("old snapshot loads");
        assert!(!old.sei_embed);
        assert!(!old.to_settings().expect("old converts").sei_embed);
    }

    #[test]
    fn native_loudness_fallback_warning_names_stage_once_and_raw_mixdown() {
        let warning = native_loudness_fallback_warning(
            "stage 'loudness': measure failed: ffmpeg not found: /nope/ffmpeg",
        );
        assert_eq!(
            warning,
            "stage 'loudness': measure failed: ffmpeg not found: /nope/ffmpeg; \
             exporting the unnormalized mixdown instead"
        );
        assert_eq!(warning.matches("stage 'loudness':").count(), 1, "{warning}");
        assert!(
            !warning.contains("falling back to single-pass"),
            "the native mux has no single-pass loudnorm fallback: {warning}"
        );
    }

    #[test]
    fn queue_stats_empty_queue_is_all_zero() {
        let queue = ExportQueue::new();
        assert_eq!(
            queue_stats(&queue),
            QueueStats {
                queued: 0,
                running: 0,
                done: 0,
                failed: 0,
                cancelled: 0,
                total: 0,
            }
        );
        // Always-present segments still render at zero; the failed and
        // cancelled segments are omitted.
        assert_eq!(queue_stats_label(&queue), "0 queued · 0 running · 0 done");
    }

    #[test]
    fn queue_stats_counts_mixed_states_and_label_is_exact() {
        let mut queue = ExportQueue::new();
        queue.enqueue(settings("a.mp4"), "a");
        queue.enqueue(settings("b.mp4"), "b");
        queue.enqueue(settings("c.mp4"), "c");
        queue.enqueue(settings("d.mp4"), "d");
        queue.enqueue(settings("e.mp4"), "e");
        queue.enqueue(settings("f.mp4"), "f");
        queue.enqueue(settings("g.mp4"), "g");
        queue.enqueue(settings("h.mp4"), "h");
        queue.enqueue(settings("i.mp4"), "i");
        // Two queued (indices 0, 1 stay Queued); one running (counts 1
        // whatever its progress); three done; one failed; two cancelled.
        queue.jobs[2].state = JobState::Running { progress01: 0.75 };
        queue.jobs[3].state = JobState::Done {
            path: PathBuf::from("d.mp4"),
        };
        queue.jobs[4].state = JobState::Done {
            path: PathBuf::from("e.mp4"),
        };
        queue.jobs[5].state = JobState::Done {
            path: PathBuf::from("f.mp4"),
        };
        queue.jobs[6].state = JobState::Failed {
            error: "encode exploded".to_string(),
        };
        queue.jobs[7].state = JobState::Cancelled;
        queue.jobs[8].state = JobState::Cancelled;

        assert_eq!(
            queue_stats(&queue),
            QueueStats {
                queued: 2,
                running: 1,
                done: 3,
                failed: 1,
                cancelled: 2,
                total: 9,
            }
        );
        assert_eq!(
            queue_stats_label(&queue),
            "2 queued · 1 running · 3 done · 1 failed · 2 cancelled"
        );
    }

    #[test]
    fn queue_stats_label_omits_failed_and_cancelled_segments_at_zero() {
        // Neither failed nor cancelled: both segments omitted.
        let mut queue = ExportQueue::new();
        queue.enqueue(settings("a.mp4"), "a");
        queue.enqueue(settings("b.mp4"), "b");
        queue.jobs[1].state = JobState::Done {
            path: PathBuf::from("b.mp4"),
        };
        let label = queue_stats_label(&queue);
        assert_eq!(label, "1 queued · 0 running · 1 done");
        assert!(!label.contains("failed"), "{label}");
        assert!(!label.contains("cancelled"), "{label}");

        // Failed present, cancelled at zero: only the cancelled
        // segment is omitted.
        let mut queue = ExportQueue::new();
        queue.enqueue(settings("a.mp4"), "a");
        queue.jobs[0].state = JobState::Failed {
            error: "boom".to_string(),
        };
        let label = queue_stats_label(&queue);
        assert_eq!(label, "0 queued · 0 running · 0 done · 1 failed");
        assert!(!label.contains("cancelled"), "{label}");

        // Cancelled present, failed at zero: only the failed segment
        // is omitted.
        let mut queue = ExportQueue::new();
        queue.enqueue(settings("a.mp4"), "a");
        queue.jobs[0].state = JobState::Cancelled;
        let label = queue_stats_label(&queue);
        assert_eq!(label, "0 queued · 0 running · 0 done · 1 cancelled");
        assert!(!label.contains("failed"), "{label}");
    }

    #[test]
    fn queue_summary_line_is_exact_three_segment_projection() {
        // `QueueStats` fields are pub (cf. the `queue_stats` literal
        // assertions above), so cases are built directly. All three
        // segments always render; running/cancelled/total are ignored.
        for (stats, expected) in [
            (
                QueueStats {
                    queued: 0,
                    running: 0,
                    done: 0,
                    failed: 0,
                    cancelled: 0,
                    total: 0,
                },
                "0 queued · 0 done · 0 failed",
            ),
            (
                QueueStats {
                    queued: 2,
                    running: 1,
                    done: 3,
                    failed: 1,
                    cancelled: 2,
                    total: 9,
                },
                "2 queued · 3 done · 1 failed",
            ),
            (
                QueueStats {
                    queued: 0,
                    running: 0,
                    done: 0,
                    failed: 4,
                    cancelled: 0,
                    total: 4,
                },
                "0 queued · 0 done · 4 failed",
            ),
            (
                QueueStats {
                    queued: 7,
                    running: 3,
                    done: 0,
                    failed: 0,
                    cancelled: 1,
                    total: 11,
                },
                "7 queued · 0 done · 0 failed",
            ),
        ] {
            assert_eq!(queue_summary_line(stats), expected, "{stats:?}");
        }
    }

    #[test]
    fn queued_count_is_zero_for_empty_and_counts_only_queued_jobs() {
        // T1914: `queued_count` delegates to `queue_stats`, so it is
        // `0` when empty and counts `JobState::Queued` jobs only --
        // running/terminal jobs never contribute.
        let empty = ExportQueue::new();
        assert_eq!(queued_count(&empty), 0);
        assert_eq!(queued_count(&empty), queue_stats(&empty).queued);

        let mut queue = ExportQueue::new();
        queue.enqueue(settings("a.mp4"), "a");
        queue.enqueue(settings("b.mp4"), "b");
        queue.enqueue(settings("c.mp4"), "c");
        queue.enqueue(settings("d.mp4"), "d");
        queue.enqueue(settings("e.mp4"), "e");
        queue.enqueue(settings("f.mp4"), "f");
        // Two queued (indices 0, 1 stay Queued); one of each other state.
        queue.jobs[2].state = JobState::Running { progress01: 0.5 };
        queue.jobs[3].state = JobState::Done {
            path: PathBuf::from("d.mp4"),
        };
        queue.jobs[4].state = JobState::Failed {
            error: "boom".to_string(),
        };
        queue.jobs[5].state = JobState::Cancelled;

        assert_eq!(queued_count(&queue), 2);
        assert_eq!(queued_count(&queue), queue_stats(&queue).queued);
    }

    #[test]
    fn finish_job_and_claim_next_finishes_running_job_and_claims_next() {
        // T1993: a Running job finished with Done becomes Done via the
        // existing `finish_claimed` write-back, and the next queued job
        // is claimed in the same call (Queued -> Running { 0.0 }).
        let mut queue = ExportQueue::new();
        let running = queue.enqueue(settings("a.mp4"), "a");
        let next = queue.enqueue(settings("b.mp4"), "b");
        let later = queue.enqueue(settings("c.mp4"), "c");
        queue.jobs[0].state = JobState::Running { progress01: 0.4 };

        let claimed = finish_job_and_claim_next(
            &mut queue,
            running,
            JobOutcome::Done {
                path: PathBuf::from("a.mp4"),
            },
        );

        assert_eq!(claimed, Some(next));
        assert_eq!(
            queue.get(running).unwrap().state,
            JobState::Done {
                path: PathBuf::from("a.mp4")
            }
        );
        assert_eq!(
            queue.get(next).unwrap().state,
            JobState::Running { progress01: 0.0 },
            "the claimed next job is running at 0.0"
        );
        assert_eq!(queue.get(later).unwrap().state, JobState::Queued);
    }

    #[test]
    fn finish_job_and_claim_next_returns_none_when_no_job_is_queued() {
        // T1993: finishing the only (running) job leaves it terminal
        // and claims nothing when the queue behind it is empty.
        let mut queue = ExportQueue::new();
        let running = queue.enqueue(settings("a.mp4"), "a");
        queue.jobs[0].state = JobState::Running { progress01: 0.75 };

        let claimed = finish_job_and_claim_next(
            &mut queue,
            running,
            JobOutcome::Failed {
                error: "boom".to_string(),
            },
        );

        assert_eq!(claimed, None);
        assert_eq!(
            queue.get(running).unwrap().state,
            JobState::Failed {
                error: "boom".to_string()
            }
        );
    }

    #[test]
    fn finish_job_and_claim_next_with_unknown_id_still_claims_next() {
        // T1993, documented semantics: an unknown id finishes nothing
        // (no job created or removed) but the claim is still
        // evaluated, so the first queued job is claimed when nothing
        // is running.
        let mut queue = ExportQueue::new();
        let first = queue.enqueue(settings("a.mp4"), "a");
        let second = queue.enqueue(settings("b.mp4"), "b");

        let claimed = finish_job_and_claim_next(
            &mut queue,
            ExportJobId(999),
            JobOutcome::Done {
                path: PathBuf::from("ghost.mp4"),
            },
        );

        assert_eq!(claimed, Some(first), "unknown id: claim still evaluated");
        assert_eq!(queue.len(), 2, "unknown id creates/removes no job");
        assert_eq!(
            queue.get(first).unwrap().state,
            JobState::Running { progress01: 0.0 }
        );
        assert_eq!(queue.get(second).unwrap().state, JobState::Queued);
    }

    #[test]
    fn finish_job_and_claim_next_with_already_terminal_job_preserves_it_and_claims_next() {
        // T1993, documented semantics: an already-terminal job is not
        // overwritten by the late outcome (existing write-back no-op),
        // but the claim is still evaluated and claims the next queued
        // job when nothing is running.
        let mut queue = ExportQueue::new();
        let done = queue.enqueue(settings("a.mp4"), "a");
        let next = queue.enqueue(settings("b.mp4"), "b");
        let later = queue.enqueue(settings("c.mp4"), "c");
        queue.jobs[0].state = JobState::Done {
            path: PathBuf::from("a.mp4"),
        };

        let claimed = finish_job_and_claim_next(
            &mut queue,
            done,
            JobOutcome::Failed {
                error: "late failure".to_string(),
            },
        );

        assert_eq!(claimed, Some(next));
        assert_eq!(
            queue.get(done).unwrap().state,
            JobState::Done {
                path: PathBuf::from("a.mp4")
            },
            "already-terminal job keeps its original state"
        );
        assert_eq!(
            queue.get(next).unwrap().state,
            JobState::Running { progress01: 0.0 }
        );
        assert_eq!(queue.get(later).unwrap().state, JobState::Queued);
    }

    #[test]
    fn finish_job_and_claim_next_cancelled_outcome_claims_next() {
        // T1993: the Cancelled outcome goes through the existing
        // `finish_as_cancelled` write-back, then claims the next job.
        let mut queue = ExportQueue::new();
        let running = queue.enqueue(settings("a.mp4"), "a");
        let next = queue.enqueue(settings("b.mp4"), "b");
        queue.jobs[0].state = JobState::Running { progress01: 0.9 };

        let claimed = finish_job_and_claim_next(&mut queue, running, JobOutcome::Cancelled);

        assert_eq!(claimed, Some(next));
        assert_eq!(queue.get(running).unwrap().state, JobState::Cancelled);
        assert_eq!(
            queue.get(next).unwrap().state,
            JobState::Running { progress01: 0.0 }
        );
    }

    #[test]
    fn finish_job_and_claim_next_claim_refused_while_another_job_is_running() {
        // T1993: the claim half is the single-flight claim, so while
        // another job is still Running nothing is claimed (the queued
        // job stays Queued) even though the finished job's write-back
        // was evaluated -- here it is already terminal, so it is
        // preserved verbatim too.
        let mut queue = ExportQueue::new();
        let done = queue.enqueue(settings("a.mp4"), "a");
        let running = queue.enqueue(settings("b.mp4"), "b");
        let queued = queue.enqueue(settings("c.mp4"), "c");
        queue.jobs[0].state = JobState::Done {
            path: PathBuf::from("a.mp4"),
        };
        queue.jobs[1].state = JobState::Running { progress01: 0.5 };

        let claimed = finish_job_and_claim_next(
            &mut queue,
            done,
            JobOutcome::Done {
                path: PathBuf::from("late.mp4"),
            },
        );

        assert_eq!(claimed, None, "single-flight: another job is running");
        assert_eq!(
            queue.get(done).unwrap().state,
            JobState::Done {
                path: PathBuf::from("a.mp4")
            }
        );
        assert_eq!(
            queue.get(running).unwrap().state,
            JobState::Running { progress01: 0.5 },
            "the still-running job is untouched"
        );
        assert_eq!(
            queue.get(queued).unwrap().state,
            JobState::Queued,
            "nothing is claimed while a job is running"
        );
    }

    #[test]
    fn job_by_id_and_job_index_by_id_find_jobs_in_mixed_states_and_none_for_unknown() {
        // T2032: lookups are state-agnostic -- one job in each state is
        // found by id and by index at its queue position -- while an
        // unknown id (and every query on an empty queue) yields `None`.
        let empty = ExportQueue::new();
        assert!(job_by_id(&empty, ExportJobId(1)).is_none());
        assert_eq!(job_index_by_id(&empty, ExportJobId(1)), None);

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
            error: "boom".to_string(),
        };
        queue.jobs[4].state = JobState::Cancelled;

        let expected: [JobLookupExpected; 5] = [
            (queued, 0, JobState::Queued),
            (
                running,
                1,
                JobState::Running { progress01: 0.5 },
            ),
            (
                done,
                2,
                JobState::Done {
                    path: PathBuf::from("c.mp4"),
                },
            ),
            (
                failed,
                3,
                JobState::Failed {
                    error: "boom".to_string(),
                },
            ),
            (cancelled, 4, JobState::Cancelled),
        ];
        for (id, index, state) in expected {
            let job = job_by_id(&queue, id).expect("known id in a mixed-state queue");
            assert_eq!(job.id, id);
            assert_eq!(job.state, state, "job {id} keeps its own state");
            assert_eq!(
                job_index_by_id(&queue, id),
                Some(index),
                "job {id} sits at its queue index"
            );
            assert_eq!(queue.jobs[index].id, id);
            // The free lookup agrees with the method form.
            assert_eq!(job_by_id(&queue, id), queue.get(id));
        }

        for unknown in [ExportJobId(0), ExportJobId(999)] {
            assert!(job_by_id(&queue, unknown).is_none(), "unknown {unknown}");
            assert_eq!(job_index_by_id(&queue, unknown), None, "unknown {unknown}");
        }
        assert_eq!(queue.len(), 5, "lookups never mutate the queue");
    }

    #[test]
    fn job_by_id_mut_finds_mixed_state_jobs_mutates_only_the_match_and_none_for_unknown() {
        // T2032: the mutable lookup reaches jobs in any state (here a
        // Failed and a Done job), the mutation is visible through
        // `job_by_id`, every other job is untouched, and an unknown id
        // returns `None` leaving the queue exactly as it was.
        let mut empty = ExportQueue::new();
        assert!(job_by_id_mut(&mut empty, ExportJobId(1)).is_none());
        assert!(empty.is_empty());

        let mut queue = ExportQueue::new();
        let queued = queue.enqueue(settings("a.mp4"), "a");
        let failed = queue.enqueue(settings("b.mp4"), "b");
        let done = queue.enqueue(settings("c.mp4"), "c");
        queue.jobs[1].state = JobState::Failed {
            error: "boom".to_string(),
        };
        queue.jobs[2].state = JobState::Done {
            path: PathBuf::from("c.mp4"),
        };

        let job = job_by_id_mut(&mut queue, failed).expect("failed job by id");
        job.label = "b (retry)".to_string();
        job.warning = Some("fallback applied".to_string());
        let before_unknown = queue.clone();
        assert!(job_by_id_mut(&mut queue, ExportJobId(999)).is_none());
        assert_eq!(queue, before_unknown, "unknown id changes nothing");

        let failed_job = job_by_id(&queue, failed).expect("failed job after mutation");
        assert_eq!(failed_job.label, "b (retry)");
        assert_eq!(failed_job.warning.as_deref(), Some("fallback applied"));
        assert_eq!(
            failed_job.state,
            JobState::Failed {
                error: "boom".to_string()
            },
            "the mutation touched only the fields it set"
        );
        assert_eq!(job_by_id(&queue, queued).unwrap().label, "a", "queued untouched");
        assert_eq!(job_by_id(&queue, queued).unwrap().state, JobState::Queued);
        let done_job = job_by_id(&queue, done).expect("done job by id");
        assert_eq!(done_job.label, "c", "done untouched");
        assert_eq!(done_job.warning, None);
        assert_eq!(
            done_job.state,
            JobState::Done {
                path: PathBuf::from("c.mp4")
            }
        );
        assert_eq!(job_index_by_id(&queue, failed), Some(1));
        assert_eq!(queue.len(), 3, "mutable lookups never add/remove jobs");

        // And the mutable lookup reaches a terminal Done job too.
        let done_job = job_by_id_mut(&mut queue, done).expect("done job mutably by id");
        done_job.label = "c (archived)".to_string();
        assert_eq!(job_by_id(&queue, done).unwrap().label, "c (archived)");
    }

    #[test]
    fn peek_next_queued_id_and_has_queued_jobs_mirror_single_flight_in_mixed_states() {
        // T2091: peek mirrors `claim_next_single_flight` eligibility --
        // `None` whenever any job is Running, otherwise the first
        // Queued job in queue order -- while `has_queued_jobs` only
        // asks whether a Queued job exists. Mixed-state fixtures
        // mirror T2032 (one job per state, assigned via `queue.jobs`).
        let empty = ExportQueue::new();
        assert_eq!(peek_next_queued_id(&empty), None);
        assert!(!has_queued_jobs(&empty));

        // Terminal-only queue: nothing queued, nothing running.
        let mut terminal = ExportQueue::new();
        let _done = terminal.enqueue(settings("a.mp4"), "a");
        let _failed = terminal.enqueue(settings("b.mp4"), "b");
        let _cancelled = terminal.enqueue(settings("c.mp4"), "c");
        terminal.jobs[0].state = JobState::Done {
            path: PathBuf::from("a.mp4"),
        };
        terminal.jobs[1].state = JobState::Failed {
            error: "boom".to_string(),
        };
        terminal.jobs[2].state = JobState::Cancelled;
        let terminal_before = terminal.clone();
        assert_eq!(peek_next_queued_id(&terminal), None);
        assert!(!has_queued_jobs(&terminal));
        assert_eq!(terminal, terminal_before, "peeks never mutate the queue");

        // Nothing running, terminals ahead of two queued jobs: the
        // first Queued in vec order wins, and it stays Queued.
        let mut queue = ExportQueue::new();
        let done = queue.enqueue(settings("a.mp4"), "a");
        let failed = queue.enqueue(settings("b.mp4"), "b");
        let cancelled = queue.enqueue(settings("c.mp4"), "c");
        let first_queued = queue.enqueue(settings("d.mp4"), "d");
        let second_queued = queue.enqueue(settings("e.mp4"), "e");
        queue.jobs[0].state = JobState::Done {
            path: PathBuf::from("a.mp4"),
        };
        queue.jobs[1].state = JobState::Failed {
            error: "boom".to_string(),
        };
        queue.jobs[2].state = JobState::Cancelled;
        assert_eq!(done, ExportJobId(1));
        assert_eq!(failed, ExportJobId(2));
        assert_eq!(cancelled, ExportJobId(3));
        let queue_before = queue.clone();
        assert_eq!(peek_next_queued_id(&queue), Some(first_queued));
        assert_ne!(peek_next_queued_id(&queue), Some(second_queued));
        assert!(has_queued_jobs(&queue));
        assert_eq!(queue, queue_before, "peek does not claim the job");
        assert_eq!(
            queue.get(first_queued).unwrap().state,
            JobState::Queued,
            "peeked job is still queued"
        );

        // A Running job ahead of the queued jobs takes the single
        // flight slot: peek refuses (`None`, like the claim) even
        // though a queued job exists -- unlike `next_queued`, which
        // still reports the front of the line.
        let mut running_first = ExportQueue::new();
        let running = running_first.enqueue(settings("a.mp4"), "a");
        let queued = running_first.enqueue(settings("b.mp4"), "b");
        running_first.jobs[0].state = JobState::Running { progress01: 0.5 };
        let running_before = running_first.clone();
        assert_eq!(peek_next_queued_id(&running_first), None);
        assert!(has_queued_jobs(&running_first), "queued behind a running job");
        assert_eq!(
            running_first.next_queued().map(|job| job.id),
            Some(queued),
            "next_queued has no single-flight guard; peek does"
        );
        assert_eq!(running_first, running_before, "peek never mutates");
        assert_eq!(
            running_first.get(running).unwrap().state,
            JobState::Running { progress01: 0.5 }
        );
        assert_eq!(running_first.get(queued).unwrap().state, JobState::Queued);

        // Running *after* a queued job blocks the peek too: the
        // single-flight refusal looks at the whole queue, not only
        // the jobs ahead of the first queued one.
        let mut running_last = ExportQueue::new();
        let queued = running_last.enqueue(settings("a.mp4"), "a");
        let _done = running_last.enqueue(settings("b.mp4"), "b");
        let running = running_last.enqueue(settings("c.mp4"), "c");
        running_last.jobs[1].state = JobState::Done {
            path: PathBuf::from("b.mp4"),
        };
        running_last.jobs[2].state = JobState::Running { progress01: 0.25 };
        assert_eq!(peek_next_queued_id(&running_last), None);
        assert!(has_queued_jobs(&running_last));
        assert_eq!(running_last.get(queued).unwrap().state, JobState::Queued);
        assert_eq!(
            running_last.get(running).unwrap().state,
            JobState::Running { progress01: 0.25 }
        );

        // Running with nothing queued behind it: both queries are
        // empty-handed.
        let mut running_only = ExportQueue::new();
        let _running = running_only.enqueue(settings("a.mp4"), "a");
        running_only.jobs[0].state = JobState::Running { progress01: 0.0 };
        assert_eq!(peek_next_queued_id(&running_only), None);
        assert!(!has_queued_jobs(&running_only));
    }

    #[test]
    fn job_state_label_is_exact_for_every_state_and_running_percent_rounds_and_clamps() {
        // T2044: one exact label per variant; Done/Failed payloads are
        // not shown.
        assert_eq!(job_state_label(&JobState::Queued), "Queued");
        assert_eq!(
            job_state_label(&JobState::Done {
                path: PathBuf::from("c.mp4")
            }),
            "Done"
        );
        assert_eq!(
            job_state_label(&JobState::Failed {
                error: "boom".to_string()
            }),
            "Failed"
        );
        assert_eq!(job_state_label(&JobState::Cancelled), "Cancelled");

        // Running: `{pct:.0}%` of the clamped fraction as a percent.
        for (progress01, expected) in [
            (0.0_f32, "Running 0%"),
            (0.25, "Running 25%"),
            (0.5, "Running 50%"),
            (0.333, "Running 33%"),
            (0.666, "Running 67%"),
            (1.0, "Running 100%"),
            // Hand-built out-of-range / non-finite fractions clamp via
            // `clamp_progress01`, like `set_progress`.
            (1.5, "Running 100%"),
            (-0.25, "Running 0%"),
            (f32::NAN, "Running 0%"),
        ] {
            assert_eq!(
                job_state_label(&JobState::Running { progress01 }),
                expected,
                "progress01 {progress01}"
            );
        }
    }

    #[test]
    fn jobs_snapshot_lists_mixed_states_in_queue_order_and_is_pure() {
        // T2044: an empty queue snapshots to an empty vec.
        assert_eq!(jobs_snapshot(&ExportQueue::new()), Vec::<ExportJobSummary>::new());

        let mut queue = ExportQueue::new();
        let queued = queue.enqueue(settings("a.mp4"), "a");
        let running = queue.enqueue(settings("b.mp4"), "b");
        let done = queue.enqueue(settings("c.mp4"), "c");
        let failed = queue.enqueue(settings("d.mp4"), "d");
        let cancelled = queue.enqueue(settings("e.mp4"), "e");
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

        let before = queue.clone();
        let snapshot = jobs_snapshot(&queue);
        assert_eq!(queue, before, "snapshotting never mutates the queue");

        // Queue order, with id/label/attempts verbatim and the exact
        // per-state labels from `job_state_label`.
        assert_eq!(
            snapshot,
            vec![
                ExportJobSummary {
                    id: queued,
                    label: "a".to_string(),
                    state_label: "Queued".to_string(),
                    attempts: 0,
                },
                ExportJobSummary {
                    id: running,
                    label: "b".to_string(),
                    state_label: "Running 50%".to_string(),
                    attempts: 1,
                },
                ExportJobSummary {
                    id: done,
                    label: "c".to_string(),
                    state_label: "Done".to_string(),
                    attempts: 0,
                },
                ExportJobSummary {
                    id: failed,
                    label: "d".to_string(),
                    state_label: "Failed".to_string(),
                    attempts: 2,
                },
                ExportJobSummary {
                    id: cancelled,
                    label: "e".to_string(),
                    state_label: "Cancelled".to_string(),
                    attempts: 0,
                },
            ]
        );

        // Snapshots are owned: mutating the queue afterwards does not
        // reach back into an earlier snapshot.
        queue.jobs[0].label = "a (renamed)".to_string();
        assert_eq!(snapshot[0].label, "a");
    }
}
