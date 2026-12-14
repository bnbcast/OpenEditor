//! Export queue (native, T539): an ordered list of export jobs with pure
//! state transitions, plus a single-job background runner.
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
//! The runner ([`run_next_in_background`]) claims the first queued job
//! (state -> `Running`), spawns one thread that executes the injected
//! runner closure with that job's [`ExportSettings`], and writes the result
//! back (`Running` -> `Done` / `Failed`). The closure is injected on
//! purpose: `crate::export::run_export` cannot produce a real video yet --
//! its pipe input closes ffmpeg's stdin immediately because no frame
//! provider feeds it (see the module TODO in `export.rs`). Calling it here
//! (with an empty pipe or an empty PNG sequence) would only turn every
//! queued job into a misleading ffmpeg failure, so this module does not
//! call it. Instead callers supply the closure:
//!
//! - TODO(T531): the native pipe runner supplies a closure that drives
//!   `export::run_export` / the Tauri-style pipe writer, feeding one raw
//!   RGBA frame per step, and returns `Ok(output_path)` or `Err(message)`.
//! - Until then, [`run_next_in_background_default`] uses a placeholder
//!   closure that fails every claimed job with
//!   [`FRAME_PROVIDER_NOT_WIRED_ERROR`] -- an honest "not wired yet"
//!   instead of a fake success or a spurious ffmpeg error.
//!
//! Cancellation of a running job is cooperative at the state level: the
//! job's state flips to `Cancelled` immediately, the background closure is
//! *not* interrupted (the queue never owns an ffmpeg handle to kill), and
//! when the closure eventually returns its result is discarded rather than
//! overwriting `Cancelled` (see `finish_claimed` in code). A future T531
//! closure can poll the queue between frames if it wants mid-encode
//! abortion. Because a cancelled job can also be removed by
//! `clear_finished` while its thread is still running, the write-back also
//! tolerates the job having disappeared entirely.

use crate::export::ExportSettings;
use std::fmt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};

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
    /// [`ExportQueue::set_progress`]); the injected-closure runner leaves
    /// it at `0.0` because its signature carries no progress callback.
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
    /// for unknown ids. Cancelling a running job does not stop the
    /// background runner thread -- it only guarantees its result is
    /// discarded on write-back; see the module docs.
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
    /// progress channel), but a future pipe runner driving
    /// `crate::export::run_export` can report per-line progress through it.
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
/// [`run_next_in_background_default`]: no frame provider feeds the ffmpeg
/// pipe yet.
pub const FRAME_PROVIDER_NOT_WIRED_ERROR: &str =
    "frame provider not wired (TODO T531: native pipe runner integration)";

/// Placeholder runner for [`run_next_in_background_default`]: always fails.
/// TODO(T531): replace with the real pipe runner that feeds frames through
/// `crate::export::run_export` (writing raw RGBA to ffmpeg's stdin) and
/// maps its outcome to `Ok(output_path)` / `Err(message)`.
fn frame_provider_not_wired(_settings: ExportSettings) -> Result<PathBuf, String> {
    Err(FRAME_PROVIDER_NOT_WIRED_ERROR.to_string())
}

/// [`run_next_in_background`] with the placeholder frame-provider runner:
/// claims the next queued job and records it as
/// [`JobState::Failed`] with [`FRAME_PROVIDER_NOT_WIRED_ERROR`], until the
/// T531 pipe runner replaces the closure. Kept separate from
/// `run_next_in_background` so tests/callers injecting a real runner never
/// silently fall back to the placeholder.
pub fn run_next_in_background_default(
    queue: Arc<Mutex<ExportQueue>>,
) -> Option<JoinHandle<ExportJobId>> {
    run_next_in_background(queue, frame_provider_not_wired)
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
    fn default_runner_fails_claimed_job_with_frame_provider_not_wired() {
        let mut queue = ExportQueue::new();
        let id = queue.enqueue(settings("render/final.mp4"), "Final");
        let queue = shared(queue);

        let handle =
            run_next_in_background_default(Arc::clone(&queue)).expect("a queued job was claimed");
        assert_eq!(handle.join().expect("runner thread"), id);

        match state_of(&queue, id) {
            JobState::Failed { error } => {
                assert!(error.contains("frame provider not wired"), "{error}");
                assert!(error.contains("T531"), "{error}");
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
}
