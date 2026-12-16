//! Autosave scheduling state for the native editor (T567).
//!
//! Pure, poll-driven logic at the core: [`AutosaveState`] owns no timer
//! and never reads a clock. The app supplies the current time as a
//! millisecond timestamp (`now_ms`, from whatever clock it already has —
//! e.g. an epoch-millis `SystemTime` reading or a monotonic instant's
//! elapsed millis) and polls [`AutosaveState::due`] e.g. once per frame:
//!
//! ```text
//! if autosave.due(now_ms) {
//!     // save the project, then:
//!     autosave.mark_saved(now_ms);
//! }
//! ```
//!
//! Any edit sets [`AutosaveState::mark_dirty`]; a successful save (manual
//! or automatic) calls [`AutosaveState::mark_saved`] with the save time.
//!
//! The interval is measured from `last_saved`, not from when the project
//! became dirty: an edit made just before the deadline is therefore saved
//! on the next poll once the deadline passes. `next_due_in_sec` is a hint
//! the app may use to schedule its next wake-up/repaint, but `due` remains
//! authoritative — it also reflects `enabled`/`dirty` changes made since
//! the hint was computed.
//!
//! The recovery half below ([`recovery_decision`]) decides, from file
//! mtimes alone, whether opening a project should offer a newer
//! autosave instead; [`load_autosave_project`] then loads an accepted
//! autosave exactly like a project file. The write half
//! ([`write_autosave`] / [`write_autosave_value`], or the stateful
//! [`AutosaveState::write_now`]) writes a snapshot to the canonical
//! [`project_io::autosave_path_for`] path (also exposed as
//! [`autosave_path_for_project`]) via `project_io`'s atomic save, so
//! writers and recovery can never disagree on where an autosave lives.
//!
//! On top of that core, [`spawn_autosave_worker`] (legacy millisecond
//! pacing) and [`spawn_autosave_worker_with_interval`] (settings-driven
//! [`Duration`], clamped to 60..=1800s by
//! [`clamp_autosave_interval_sec`]) are opt-in seams for
//! apps that would rather not poll `due` themselves: they spawn a named
//! background thread owning a private [`AutosaveState`], driven only
//! through [`AutosaveWorkerHandle`] (`mark_dirty` on edits,
//! `mark_saved`/`clear_pending` after a manual save or when abandoning
//! a pending demand, `needs_autosave` to mirror the dirty flag,
//! `set_enabled` from settings, `state_snapshot` to observe), and calls
//! the app's write closure whenever [`should_autosave_now`] fires. The
//! pure poll-driven core above remains authoritative and unchanged.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::model;
use crate::project_io;

/// Default autosave interval in seconds (5 minutes).
pub const DEFAULT_INTERVAL_SEC: u64 = 300;

/// Minimum user-configurable autosave interval in seconds (1 minute).
///
/// Web parity: the web settings store clamps its interval (in minutes)
/// with `Math.max(1, Math.min(30, minutes))`
/// (`apps/web/src/stores/settings-store.ts`, `setAutoSaveInterval`), so
/// the native settings range is 60..=1800 seconds.
pub const AUTOSAVE_INTERVAL_MIN_SEC: i64 = 60;

/// Maximum user-configurable autosave interval in seconds (30 minutes).
/// See [`AUTOSAVE_INTERVAL_MIN_SEC`] for the web-parity source.
pub const AUTOSAVE_INTERVAL_MAX_SEC: i64 = 1800;

/// Clamp a user-supplied autosave interval in seconds to
/// [`AUTOSAVE_INTERVAL_MIN_SEC`]..=[`AUTOSAVE_INTERVAL_MAX_SEC`]
/// (60..=1800, i.e. the web store's 1..=30 minutes): values below the
/// minimum (including `0` and negatives) become the minimum, values
/// above the maximum become the maximum, in-range values pass through.
pub fn clamp_autosave_interval_sec(secs: i64) -> i64 {
    secs.clamp(AUTOSAVE_INTERVAL_MIN_SEC, AUTOSAVE_INTERVAL_MAX_SEC)
}

const MS_PER_SEC: u64 = 1000;

/// Whether a project needs an autosave, and when one is next due.
///
/// All times are caller-supplied millisecond timestamps on a single
/// consistent clock (only differences between them are used, so any epoch
/// works). A backwards jump (`now_ms < last_saved`, e.g. a clock
/// adjustment) counts as zero elapsed time via `saturating_sub` — it can
/// defer an autosave, never trigger one early (except when
/// `interval_sec == 0`, see [`AutosaveState::due`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AutosaveState {
    /// Millisecond timestamp (caller clock) of the last successful save;
    /// `0` means "never saved / unknown" (see [`AutosaveState::default`]).
    pub last_saved: u64,
    /// Whether the project has unsaved changes. Set by
    /// [`mark_dirty`](Self::mark_dirty), cleared by
    /// [`mark_saved`](Self::mark_saved).
    pub dirty: bool,
    /// Whether autosave is enabled at all (e.g. mirrors
    /// `Settings.autosave`). While `false`, `due` is always `false`
    /// regardless of `dirty`/elapsed time; the dirty flag is retained, so
    /// re-enabling after the interval has elapsed saves on the next poll.
    pub enabled: bool,
    /// Minimum seconds between autosaves, measured from `last_saved`.
    /// `0` means "due on the next poll whenever dirty and enabled".
    pub interval_sec: u64,
}

impl AutosaveState {
    /// A clean, enabled state whose interval counts from `now_ms`
    /// (typically app start, project open, or a manual save), using
    /// [`DEFAULT_INTERVAL_SEC`].
    pub fn new(now_ms: u64) -> Self {
        Self {
            last_saved: now_ms,
            dirty: false,
            enabled: true,
            interval_sec: DEFAULT_INTERVAL_SEC,
        }
    }

    /// Like [`new`](Self::new) with a custom `interval_sec`.
    pub fn with_interval(now_ms: u64, interval_sec: u64) -> Self {
        Self {
            interval_sec,
            ..Self::new(now_ms)
        }
    }

    /// Record an edit: the project now has unsaved changes. Idempotent,
    /// and retained while disabled (see the `enabled` field docs).
    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    /// Record a successful save at `now_ms`: clears `dirty` and restarts
    /// the interval from `now_ms`. Applies even while disabled — a save
    /// happened, so the project is clean and the clock restarts.
    pub fn mark_saved(&mut self, now_ms: u64) {
        self.last_saved = now_ms;
        self.dirty = false;
    }

    /// Unix-seconds form of [`mark_saved`](Self::mark_saved): records a
    /// successful save at epoch second `now_unix` by delegating to it
    /// with the equivalent millisecond timestamp (`now_unix * 1000`,
    /// saturating at `u64::MAX`). For callers on the unix-second clock
    /// used by [`should_autosave_now`]/[`next_autosave_due_unix`]; the
    /// millisecond API above remains the core.
    pub fn mark_saved_at(&mut self, now_unix: u64) {
        self.mark_saved(now_unix.saturating_mul(MS_PER_SEC));
    }

    /// Record that an autosave snapshot was just written to disk at
    /// `now_ms`: clears `dirty` and restarts the interval from `now_ms`
    /// (exactly [`mark_saved`](Self::mark_saved)). This is the state
    /// counterpart of a disk write — call it only after a write has
    /// succeeded (or use [`write_now`](Self::write_now), which does so
    /// itself). `mark_saved_at` is deliberately *not* used here: it
    /// takes unix *seconds* and converts to milliseconds, whereas this
    /// method's clock is already milliseconds.
    pub fn record_write(&mut self, now_ms: u64) {
        self.mark_saved(now_ms);
    }

    /// Write `file` as the autosave for `project_path` (see
    /// [`write_autosave`]) and, only on success, record the write at
    /// `now_ms` via [`record_write`](Self::record_write): returns the
    /// canonical autosave path written, with `last_saved == now_ms` and
    /// `dirty == false`.
    ///
    /// Failure semantics: on `Err` (the stringified
    /// `project_io::ProjectIoError`) the state is left completely
    /// untouched — `last_saved`, `dirty`, `enabled` and `interval_sec`
    /// are all unchanged — so a later poll can retry while the project
    /// is still dirty. This is unconditional: `write_now` does not
    /// consult [`due`](Self::due)/`enabled`/`interval_sec` itself; the
    /// caller decides *when* to write (e.g. when `due` fires), and a
    /// direct call while disabled still records the save, like
    /// `mark_saved`.
    pub fn write_now(
        &mut self,
        project_path: &Path,
        file: &model::ProjectFile,
        now_ms: u64,
    ) -> Result<PathBuf, String> {
        let autosave_path = write_autosave(project_path, file)?;
        self.record_write(now_ms);
        Ok(autosave_path)
    }

    /// Enable or disable autosave without touching `dirty`/`last_saved`.
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    /// Change the interval without touching `dirty`/`last_saved` (so
    /// shortening it below the already-elapsed time makes the state due
    /// on the next poll).
    pub fn set_interval_sec(&mut self, interval_sec: u64) {
        self.interval_sec = interval_sec;
    }

    /// The `last_saved` timestamp (alias emphasizing the unit).
    pub fn last_saved_ms(&self) -> u64 {
        self.last_saved
    }

    /// `last_saved` in whole unix seconds (millisecond timestamp
    /// truncated by `/ 1000`). Preserves the `0` = "never saved /
    /// unknown" sentinel of [`AutosaveState::default`].
    pub fn last_save_unix(&self) -> u64 {
        self.last_saved / MS_PER_SEC
    }

    /// Milliseconds between `last_saved` and `now_ms`, saturating at `0`
    /// when `now_ms` is earlier than `last_saved`.
    pub fn elapsed_ms(&self, now_ms: u64) -> u64 {
        now_ms.saturating_sub(self.last_saved)
    }

    /// Whether an autosave should happen at `now_ms`: enabled, dirty,
    /// and at least `interval_sec` elapsed since `last_saved`
    /// (the boundary itself is due). With `interval_sec == 0` any dirty,
    /// enabled state is due — including at `now_ms == last_saved`.
    pub fn due(&self, now_ms: u64) -> bool {
        self.enabled && self.dirty && self.elapsed_ms(now_ms) >= self.interval_ms()
    }

    /// Seconds until this state becomes due at `now_ms`, for scheduling
    /// the app's next poll/wake-up:
    ///
    /// - `None` — never due under the current state: autosave is disabled
    ///   or the project is clean. (Becoming dirty later schedules a
    ///   deadline `interval_sec` after `last_saved`, which may already
    ///   have passed.)
    /// - `Some(0)` — due now; exactly the `enabled && dirty` states where
    ///   [`due`](Self::due) returns `true`.
    /// - `Some(n)` with `n >= 1` — due in `n` seconds, where the remaining
    ///   milliseconds are rounded *up* to whole seconds, so a value of
    ///   `Some(0)` unambiguously means "due now".
    pub fn next_due_in_sec(&self, now_ms: u64) -> Option<u64> {
        if !self.enabled || !self.dirty {
            return None;
        }
        let remaining_ms = self.interval_ms().saturating_sub(self.elapsed_ms(now_ms));
        // Ceil(ms / 1000) written to avoid overflowing near u64::MAX.
        Some(remaining_ms / MS_PER_SEC + u64::from(!remaining_ms.is_multiple_of(MS_PER_SEC)))
    }

    /// `interval_sec` in milliseconds, saturating at `u64::MAX` instead
    /// of overflowing for absurdly large intervals.
    fn interval_ms(&self) -> u64 {
        self.interval_sec.saturating_mul(MS_PER_SEC)
    }
}

impl Default for AutosaveState {
    /// Enabled, clean, [`DEFAULT_INTERVAL_SEC`] interval, and
    /// `last_saved == 0` ("never saved"). Prefer [`AutosaveState::new`]
    /// with the current time at startup/open so the first interval counts
    /// from then rather than from a `0` timestamp.
    fn default() -> Self {
        Self {
            last_saved: 0,
            dirty: false,
            enabled: true,
            interval_sec: DEFAULT_INTERVAL_SEC,
        }
    }
}

/// Whether an autosave should happen now, on a unix-seconds (-epoch)
/// clock: the decision layer over [`AutosaveState::due`].
///
/// The normal forward-clock case delegates to `due(now_unix * 1000)`
/// (saturating), so it inherits `due`'s core rule — enabled, dirty,
/// and at least `interval_sec` elapsed since `last_saved`, boundary
/// included. On top of that core this layer adds:
///
/// - `enabled == false` (the caller's gate) blocks saving, and so does
///   `state.enabled == false` (via `due`): either being off wins.
/// - Never-saved-yet (`state.last_saved == 0`, the
///   [`AutosaveState::default`] sentinel) and dirty → due immediately:
///   there is no previous save to measure the interval from, so unsaved
///   work is protected on the first poll rather than after a nominal
///   interval from the epoch. (A state made with
///   [`AutosaveState::new`] at a real timestamp is *not* in this case —
///   its `last_saved` is the open/baseline time, as in `due` — and
///   `new(0)` is indistinguishable from never-saved, so it shares this
///   branch; at any realistic current time both readings are due
///   anyway.)
/// - Backward clock (`now_unix` before the last save, at whole-second
///   granularity) → due. This deliberately differs from
///   [`AutosaveState::due`], where a backwards jump counts as zero
///   elapsed and defers: here an extra save is preferred over waiting
///   out a possibly large clock correction, and the save itself (via
///   [`AutosaveState::mark_saved_at`]) re-baselines `last_saved` to the
///   corrected clock. Clean or disabled states are never due, even
///   with a backwards clock.
pub fn should_autosave_now(state: &AutosaveState, now_unix: u64, enabled: bool) -> bool {
    if !enabled || !state.dirty {
        return false;
    }
    if state.last_saved == 0 {
        return true;
    }
    if now_unix < state.last_save_unix() {
        return true;
    }
    state.due(now_unix.saturating_mul(MS_PER_SEC))
}

/// The unix second at which the next autosave is nominally due:
/// `last_save_unix + interval_sec` (saturating) when the project is
/// dirty and autosave is enabled — both the caller's `enabled` gate
/// and `state.enabled` must be on — and `None` otherwise (clean or
/// disabled), mirroring [`AutosaveState::next_due_in_sec`]'s `None`
/// cases in absolute-clock form.
///
/// This is the nominal deadline derived from `last_saved` alone (it
/// takes no `now`), so for the never-saved sentinel it is
/// `interval_sec` after the epoch — already in the past at any
/// realistic time — and it does not express
/// [`should_autosave_now`]'s backward-clock fail-safe. As with
/// `next_due_in_sec`, `should_autosave_now` is authoritative; use this
/// only to schedule the next poll/wake-up.
pub fn next_autosave_due_unix(state: &AutosaveState, enabled: bool) -> Option<u64> {
    if !enabled || !state.enabled || !state.dirty {
        return None;
    }
    Some(state.last_save_unix().saturating_add(state.interval_sec))
}

// --- Background worker seam (opt-in): poll-driven core on a thread. ---
//
// Everything above is pure and clock-free; the worker below is the one
// place that owns a thread and reads `SystemTime`. It owns a private
// `AutosaveState` and republishes it into a shared snapshot slot; the
// app talks to it only through `AutosaveWorkerHandle`.

/// Worker wake-up cadence: the thread sleeps in chunks of this length
/// and re-checks the stop flag (and the dirty/enabled control flags)
/// after each chunk, so `shutdown` joins within roughly one chunk and
/// dirty/enabled detection latency is at most roughly one chunk.
const WORKER_POLL_MS: u64 = 100;

/// Current unix time in milliseconds (`SystemTime` epoch millis,
/// saturating at `u64::MAX`; `0` if the clock is before the epoch).
fn system_now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// The worker's due-pacing interval in whole seconds, derived from an
/// `interval_ms` budget: `ceil(interval_ms / 1000)`, floored at `1`.
/// This is the worker's documented 1-second granularity floor —
/// sub-second budgets (e.g. `50`ms in tests) collapse to a 1-second
/// `interval_sec` in the worker's state, so *repeat* saves are paced at
/// 1-second granularity even though checks happen every
/// `WORKER_POLL_MS`. (The very first save is exempt: see
/// [`spawn_autosave_worker`].) Failure-retry pacing, by contrast, uses
/// the raw `interval_ms`, so it is not subject to this rounding.
fn worker_interval_sec(interval_ms: u64) -> u64 {
    (interval_ms.saturating_add(MS_PER_SEC - 1) / MS_PER_SEC).max(1)
}

/// Sanitize a settings-driven interval [`Duration`] for
/// [`spawn_autosave_worker_with_interval`]: whole seconds via
/// [`clamp_autosave_interval_sec`] (60..=1800). Zero/tiny durations
/// (even sub-second) become the 60s minimum and huge ones the 1800s
/// maximum, so a bad settings value can neither hot-spin the worker
/// nor stall autosaves indefinitely. Sub-second remainders are
/// truncated, matching the worker's whole-second due granularity (see
/// [`worker_interval_sec`]); the legacy millisecond spawn path does
/// not go through here and keeps its exact historical pacing.
fn sanitize_autosave_interval(interval: Duration) -> Duration {
    let secs = i64::try_from(interval.as_secs()).unwrap_or(i64::MAX);
    Duration::from_secs(
        u64::try_from(clamp_autosave_interval_sec(secs))
            .unwrap_or(AUTOSAVE_INTERVAL_MIN_SEC as u64),
    )
}

/// Pure loop-sleep slice before the worker's next poll for a pacing
/// `interval`: at most one `WORKER_POLL_MS` chunk (so `shutdown` and
/// dirty/enabled detection stay within roughly one chunk however long
/// the pacing interval is), reduced to the interval itself when it is
/// sub-chunk, and exactly one chunk for a zero interval (never a
/// zero-length busy loop). The worker does not sleep for the whole
/// pacing interval — it polls in these slices and gates writes by
/// elapsed time — which is what keeps a clamped 60s+ interval's
/// shutdown responsive instead of waiting out the interval. Factored
/// pure so the slicing/clamp behavior is testable without timing a
/// real (>= 60s) clamped interval.
fn next_tick_delay(interval: Duration) -> Duration {
    let poll = Duration::from_millis(WORKER_POLL_MS);
    if interval.is_zero() {
        poll
    } else {
        interval.min(poll)
    }
}

/// Shared snapshot slot republishing the worker's private state to
/// [`AutosaveWorkerHandle::state_snapshot`] callers.
type SharedAutosaveState = Arc<Mutex<AutosaveState>>;

/// Lock the shared snapshot slot, recovering the inner state if a holder
/// panicked while holding it (a poisoned snapshot must not wedge the
/// worker or `state_snapshot` callers).
fn lock_state(shared: &Mutex<AutosaveState>) -> MutexGuard<'_, AutosaveState> {
    shared.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Publish the worker's current state into the shared snapshot slot.
fn publish_state(shared: &Mutex<AutosaveState>, state: AutosaveState) {
    *lock_state(shared) = state;
}

/// A manual-save instruction queued by [`AutosaveWorkerHandle`] for
/// the worker thread, in a single slot (latest wins — there is no
/// command channel or pending-snapshot queue to drain: the worker's
/// write closure reads app state live, so all it needs to know is
/// "a manual save happened / drop the demand"). The worker takes it
/// at the top of each poll — before mirroring the dirty flag and
/// before its due check — so a queued mark always suppresses the
/// pending write, while edits made after the mark was queued still
/// re-dirty via the flag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WorkerSaveMark {
    /// A manual save succeeded at this millisecond timestamp: apply
    /// [`AutosaveState::mark_saved`] (never moving `last_saved`
    /// backwards past a worker write that raced it).
    MarkSaved(u64),
    /// Drop the pending autosave demand without recording a save:
    /// clear dirty only, keeping `last_saved`.
    ClearPending,
}

/// Shared single-slot manual-save queue between
/// [`AutosaveWorkerHandle`] and the worker thread (latest queued
/// [`WorkerSaveMark`] wins; see [`lock_save_mark`]).
type WorkerSaveMarkSlot = Arc<Mutex<Option<WorkerSaveMark>>>;

/// Lock the shared save-mark slot, recovering the inner value if a
/// holder panicked while holding it (same rationale as [`lock_state`]).
fn lock_save_mark(
    shared: &Mutex<Option<WorkerSaveMark>>,
) -> MutexGuard<'_, Option<WorkerSaveMark>> {
    shared.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Handle to a background autosave worker spawned by
/// [`spawn_autosave_worker`]: the app's only control surface over the
/// thread. The worker thread is named `"openreel-autosave"`, owns its
/// [`AutosaveState`] privately, and mirrors control flags pushed through
/// this handle into that state on every poll:
///
/// - [`mark_dirty`](Self::mark_dirty) — call on every edit.
/// - [`mark_saved`](Self::mark_saved) — record a manual save so the
///   worker drops its pending demand instead of rewriting the project.
/// - [`clear_pending`](Self::clear_pending) — drop the pending demand
///   without recording a save (interval clock untouched).
/// - [`needs_autosave`](Self::needs_autosave) — mirror of the dirty flag.
/// - [`set_enabled`](Self::set_enabled) — mirror the autosave setting.
/// - [`state_snapshot`](Self::state_snapshot) — observe the worker's
///   state (a point-in-time clone; used e.g. to show "saved HH:MM:SS").
/// - [`shutdown`](Self::shutdown) — stop and *join* the thread.
///
/// Dropping the handle without `shutdown` only *requests* stop (the
/// thread is detached and exits at its next poll check, finishing any
/// write already in flight); use `shutdown` when the app needs the
/// thread provably gone — e.g. before opening another project whose
/// writes would race this worker's.
pub struct AutosaveWorkerHandle {
    /// Join handle of the worker thread; `None` after [`shutdown`]
    /// took it, or from the start if the OS refused to spawn the
    /// thread (an inert worker: flags/snapshots still update through
    /// this handle, but nothing is ever written).
    handle: Option<JoinHandle<()>>,
    /// Stop request shared with the worker; set by `shutdown`/`Drop`.
    stop: Arc<AtomicBool>,
    /// Dirty signal shared with the worker: set by
    /// [`mark_dirty`](Self::mark_dirty), mirrored into the worker's
    /// state each poll, and cleared by the worker immediately *before*
    /// a write attempt so an edit landing during the write re-sets it
    /// and is not lost when the write succeeds.
    dirty: Arc<AtomicBool>,
    /// Enabled gate shared with the worker (see
    /// [`set_enabled`](Self::set_enabled)); also passed as the caller
    /// gate to [`should_autosave_now`] each poll.
    enabled: Arc<AtomicBool>,
    /// Queued manual-save instruction for the worker (single slot,
    /// latest wins; see [`WorkerSaveMark`]). Set by
    /// [`mark_saved`](Self::mark_saved) /
    /// [`clear_pending`](Self::clear_pending) under the slot lock
    /// together with clearing `dirty`; taken by the worker at the top
    /// of each poll, before it re-mirrors `dirty`.
    save_mark: WorkerSaveMarkSlot,
    /// Latest published copy of the worker's private state, for
    /// [`state_snapshot`](Self::state_snapshot). `AutosaveState` is
    /// `Clone`+`Copy`, so snapshotting is a plain clone of this slot —
    /// no separate snapshot type is needed.
    shared_state: SharedAutosaveState,
}

impl AutosaveWorkerHandle {
    /// Record an edit: the project now has unsaved changes, so the
    /// worker will autosave once [`should_autosave_now`] fires for its
    /// state (see [`spawn_autosave_worker`] for pacing). Idempotent and
    /// safe to call from any thread (e.g. the UI thread on each edit);
    /// retained while disabled, like
    /// [`AutosaveState::mark_dirty`].
    pub fn mark_dirty(&self) {
        self.dirty.store(true, Ordering::SeqCst);
        // Reflect immediately in the snapshot slot; the worker also
        // re-syncs from the flag on its next poll, so a race with the
        // worker publishing post-write state can only delay the
        // snapshot by one poll, never lose the dirty signal.
        lock_state(&self.shared_state).dirty = true;
    }

    /// Record a successful manual save (at the current system time):
    /// the worker's pending autosave demand is dropped so it does not
    /// redundantly rewrite what was just saved, and its interval
    /// restarts from now — the worker-thread form of
    /// [`AutosaveState::mark_saved`]. The dirty flag clears immediately
    /// (see [`needs_autosave`](Self::needs_autosave)); the worker
    /// applies the queued mark on its next poll, before re-mirroring
    /// edits, so an edit made after this call re-dirties normally.
    /// Applies even while disabled, like `AutosaveState::mark_saved`.
    pub fn mark_saved(&self) {
        let now_ms = system_now_ms();
        {
            // Clear dirty while holding the slot lock so a worker
            // write failing concurrently cannot resurrect it after
            // this mark is queued (its Err branch checks the slot
            // under the same lock before restoring the flag).
            let mut slot = lock_save_mark(&self.save_mark);
            self.dirty.store(false, Ordering::SeqCst);
            *slot = Some(WorkerSaveMark::MarkSaved(now_ms));
        }
        // Reflect immediately in the snapshot slot, like mark_dirty.
        lock_state(&self.shared_state).mark_saved(now_ms);
    }

    /// Drop the pending autosave demand without recording a save: the
    /// worker clears its dirty flag on its next poll but keeps its
    /// `last_saved`, so the interval still measures from the previous
    /// save (and a never-saved worker stays immediately due on the
    /// next edit). Use when there is nothing left to protect and no
    /// save to record — rather than [`mark_saved`](Self::mark_saved),
    /// which restarts the interval clock. Also cancels any
    /// failure-retry pacing. If both are queued before a poll, the
    /// latest wins (single slot).
    pub fn clear_pending(&self) {
        {
            let mut slot = lock_save_mark(&self.save_mark);
            self.dirty.store(false, Ordering::SeqCst);
            *slot = Some(WorkerSaveMark::ClearPending);
        }
        // Reflect immediately in the snapshot slot, like mark_dirty.
        lock_state(&self.shared_state).dirty = false;
    }

    /// Whether unsaved changes are pending autosave: the handle-side
    /// mirror of [`AutosaveState::dirty`] (set by
    /// [`mark_dirty`](Self::mark_dirty); cleared when the worker
    /// starts a write attempt and on success, and immediately by
    /// [`mark_saved`](Self::mark_saved) /
    /// [`clear_pending`](Self::clear_pending); restored if a write
    /// fails). Says nothing about *due*-ness — `enabled` and the
    /// interval still gate the actual write; pair with
    /// [`state_snapshot`](Self::state_snapshot) +
    /// [`should_autosave_now`] for that.
    pub fn needs_autosave(&self) -> bool {
        self.dirty.load(Ordering::SeqCst)
    }

    /// Enable or disable autosave without touching dirty/last-saved —
    /// the worker-thread form of [`AutosaveState::set_enabled`]. While
    /// disabled the worker never calls the write closure; re-enabling
    /// resumes from the retained dirty flag (and saves on the next due
    /// poll if the interval has already elapsed).
    pub fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::SeqCst);
        lock_state(&self.shared_state).enabled = enabled;
    }

    /// A clone of the worker's state as of its last poll/publish.
    /// Point-in-time and approximate (the worker may be mid-write when
    /// this is called); authoritative for display only — the worker's
    /// private state, not this snapshot, drives save decisions.
    pub fn state_snapshot(&self) -> AutosaveState {
        *lock_state(&self.shared_state)
    }

    /// Request stop and join the worker thread. Prompt: the worker
    /// checks the stop flag every `WORKER_POLL_MS` chunk, so this
    /// returns within roughly one chunk plus any write already in
    /// flight. A write closure that panics kills the worker; its join
    /// error is swallowed here (the thread is gone either way).
    pub fn shutdown(mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for AutosaveWorkerHandle {
    /// Best-effort stop only: set the stop flag and detach. Deliberately
    /// does *not* join — dropping must never block (e.g. on a long write
    /// already in flight); the detached thread notices the flag at its
    /// next poll (≤`WORKER_POLL_MS` later, or after the in-flight
    /// write returns) and exits, dropping its clones of the shared
    /// flags. Call [`shutdown`](Self::shutdown) to join instead.
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

/// Spawn the background autosave worker with its historical
/// millisecond pacing parameter, delegating to the shared worker core
/// with `Duration::from_millis(interval_ms)` — byte-identical timing
/// for existing callers (the app passes
/// `DEFAULT_INTERVAL_SEC * 1000`, i.e. exactly
/// `Duration::from_secs(DEFAULT_INTERVAL_SEC)`). Sub-second budgets
/// keep their documented `worker_interval_sec` 1-second floor for
/// repeat-save pacing; see the shared core docs below.
pub fn spawn_autosave_worker<F>(write_fn: F, interval_ms: u64) -> AutosaveWorkerHandle
where
    F: FnMut() -> Result<(), String> + Send + 'static,
{
    spawn_autosave_worker_inner(write_fn, Duration::from_millis(interval_ms))
}

/// Spawn the background autosave worker with a settings-driven pacing
/// `interval`, delegating to the shared worker core after sanitizing
/// it to whole seconds clamped to
/// [`AUTOSAVE_INTERVAL_MIN_SEC`]..=[`AUTOSAVE_INTERVAL_MAX_SEC`]
/// (web-parity 1..=30 minutes, see [`clamp_autosave_interval_sec`]),
/// so zero/tiny intervals become 60s instead of busy-looping and huge
/// ones become 1800s. The loop still polls in `WORKER_POLL_MS` slices
/// (see `next_tick_delay`), so `shutdown` stays prompt however long
/// the clamped interval is; the first dirty save is still immediate
/// via the never-saved sentinel (see the shared core docs below).
pub fn spawn_autosave_worker_with_interval<F>(
    write_fn: F,
    interval: Duration,
) -> AutosaveWorkerHandle
where
    F: FnMut() -> Result<(), String> + Send + 'static,
{
    spawn_autosave_worker_inner(write_fn, sanitize_autosave_interval(interval))
}

/// Spawn the background autosave worker (thread `"openreel-autosave"`)
/// and return its handle.
///
/// The worker owns a private [`AutosaveState`] seeded with
/// `last_saved == 0` (never-saved), `enabled == true`, `dirty == false`,
/// and `interval_sec == worker_interval_sec(interval_ms)` — i.e.
/// `ceil(interval_ms / 1000)`, floored at 1 second (see
/// `worker_interval_sec` for the granularity floor this imposes on
/// repeat-save pacing). It then loops, sleeping in
/// `WORKER_POLL_MS` chunks and re-checking stop/dirty/enabled after
/// each:
///
/// 1. Take any queued [`AutosaveWorkerHandle::mark_saved`] /
///    [`clear_pending`](AutosaveWorkerHandle::clear_pending)
///    instruction and apply it (clearing dirty; `mark_saved` also
///    restarts the interval and cancels failure-retry pacing), then
///    mirror the handle's flags into its state (`set_enabled` +
///    `mark_dirty`) and publish a snapshot. Applying the mark before
///    mirroring dirty means edits made after a manual save survive
///    it, and a queued mark suppresses the due check below.
/// 2. If `should_autosave_now(&state, now_unix, enabled)` — with
///    now-from-`SystemTime` — call `write_fn()`. The never-saved seed
///    makes the *first* dirty save due immediately (that function's
///    sentinel branch), so a freshly spawned worker protects work
///    without waiting a full interval; later saves are paced by
///    `interval_sec` as usual.
/// 3. On `Ok(())`: `mark_saved` at the post-write millisecond time.
///    (The seconds-granularity [`AutosaveState::mark_saved_at`] would
///    truncate to `now_unix * 1000`; the worker's state is ms-based, so
///    it uses the ms form — same semantics, no truncation.) Edits that
///    landed *during* the write survive: the dirty flag is cleared
///    before the write and re-mirrored afterwards.
/// 4. On `Err(_)`: the error string is dropped (log inside `write_fn`
///    if needed), the state stays dirty, and the next attempt is paced
///    to at least `interval_ms` later (`retry_not_before`) — the poll
///    loop keeps checking stop/flags every chunk in the meantime, so
///    failures never hot-spin and never delay shutdown.
///
/// If the OS refuses to spawn the thread, the returned handle is inert
/// (its `state_snapshot` still tracks `mark_dirty`/`set_enabled` calls,
/// but no write ever happens). A panicking `write_fn` kills the worker
/// thread the same way `Drop` without `shutdown` detaches it; the app's
/// remedy is [`AutosaveWorkerHandle::shutdown`] (join error swallowed)
/// and, if desired, spawning a fresh worker.
fn spawn_autosave_worker_inner<F>(
    mut write_fn: F,
    interval: Duration,
) -> AutosaveWorkerHandle
where
    F: FnMut() -> Result<(), String> + Send + 'static,
{
    // Whole-millisecond pacing budget for due/retry computations,
    // saturating (never wrapping) for absurd durations. For the
    // legacy spawn path this is exactly the caller's `interval_ms`.
    let interval_ms = u64::try_from(interval.as_millis()).unwrap_or(u64::MAX);
    let stop = Arc::new(AtomicBool::new(false));
    let dirty = Arc::new(AtomicBool::new(false));
    let enabled = Arc::new(AtomicBool::new(true));
    let save_mark: WorkerSaveMarkSlot = Arc::new(Mutex::new(None));
    let initial_state = AutosaveState {
        last_saved: 0,
        dirty: false,
        enabled: true,
        interval_sec: worker_interval_sec(interval_ms),
    };
    let shared_state: SharedAutosaveState = Arc::new(Mutex::new(initial_state));

    let thread_stop = Arc::clone(&stop);
    let thread_dirty = Arc::clone(&dirty);
    let thread_enabled = Arc::clone(&enabled);
    let thread_save_mark = Arc::clone(&save_mark);
    let thread_shared = Arc::clone(&shared_state);
    let handle = thread::Builder::new()
        .name("openreel-autosave".to_string())
        .spawn(move || {
            let mut state = initial_state;
            // Earliest ms at which a failed write may be retried;
            // `0` = no retry pending (first attempt is gated only by
            // should_autosave_now).
            let mut retry_not_before_ms: u64 = 0;
            while !thread_stop.load(Ordering::SeqCst) {
                let enabled_now = thread_enabled.load(Ordering::SeqCst);
                state.set_enabled(enabled_now);
                // Apply a queued manual-save mark before mirroring
                // dirty: the mark clears this poll's pending demand
                // (and, for MarkSaved, restarts the interval), while
                // edits queued after the mark re-dirty just below.
                if let Some(mark) = lock_save_mark(&thread_save_mark).take() {
                    match mark {
                        // Never move last_saved backwards: a worker
                        // write that raced the manual save may have
                        // recorded a later time.
                        WorkerSaveMark::MarkSaved(at_ms) => {
                            state.mark_saved(at_ms.max(state.last_saved));
                        }
                        WorkerSaveMark::ClearPending => {
                            state.dirty = false;
                        }
                    }
                    retry_not_before_ms = 0;
                }
                if thread_dirty.load(Ordering::SeqCst) {
                    state.mark_dirty();
                }
                publish_state(&thread_shared, state);

                let now_ms = system_now_ms();
                let due = now_ms >= retry_not_before_ms
                    && should_autosave_now(&state, now_ms / MS_PER_SEC, enabled_now);
                // Re-check the save-mark slot at the last moment: a
                // manual save that landed after the poll-top take
                // suppresses this write; the next poll applies the mark.
                let save_mark_pending =
                    due && lock_save_mark(&thread_save_mark).is_some();
                if due && !save_mark_pending {
                    // Clear before writing: an edit during the write
                    // re-sets the flag and is re-mirrored below/next
                    // poll instead of being cleared by this save.
                    thread_dirty.store(false, Ordering::SeqCst);
                    match write_fn() {
                        Ok(()) => {
                            state.mark_saved(system_now_ms());
                            retry_not_before_ms = 0;
                            if thread_dirty.load(Ordering::SeqCst) {
                                state.mark_dirty();
                            }
                        }
                        Err(_) => {
                            // Keep dirty (state untouched) and restore
                            // the flag; pace the retry by interval_ms.
                            // Unless a manual save landed during the
                            // write: its queued mark supersedes this
                            // failure. The handle clears the flag under
                            // the slot lock, so checking under the same
                            // lock cannot race that clear.
                            if lock_save_mark(&thread_save_mark).is_none() {
                                thread_dirty.store(true, Ordering::SeqCst);
                            }
                            retry_not_before_ms =
                                system_now_ms().saturating_add(interval_ms);
                        }
                    }
                    state.set_enabled(thread_enabled.load(Ordering::SeqCst));
                    publish_state(&thread_shared, state);
                }

                thread::sleep(next_tick_delay(interval));
            }
            publish_state(&thread_shared, state);
        })
        .ok();

    AutosaveWorkerHandle {
        handle,
        stop,
        dirty,
        enabled,
        save_mark,
        shared_state,
    }
}

/// What to do about a possible autosave of a project being opened,
/// decided by comparing file modification times (see
/// [`recovery_decision`]). Derived from the path-free [`RecoveryKind`]
/// so the comparison itself stays unit-testable without a filesystem.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecoveryDecision {
    /// An autosave exists and is newer than the project file (or the
    /// project file is missing/unreadable): ask the user whether to
    /// recover it, loading it with [`load_autosave_project`] on a yes.
    Prompt {
        /// Path of the autosave file to offer loading.
        autosave_path: PathBuf,
        /// Autosave mtime, epoch milliseconds.
        autosave_mtime: u64,
        /// Project mtime, epoch milliseconds; `0` when the project file
        /// was missing or its mtime unreadable (the autosave is then
        /// the only copy, so it is offered regardless of comparison).
        project_mtime: u64,
    },
    /// An autosave exists but is older than (or exactly as old as) the
    /// project file: open the project as-is and ignore the autosave.
    /// Ties favour the project, so equal mtimes — including pairs
    /// within the filesystem's timestamp granularity — never prompt.
    UseProject,
    /// No usable autosave: it is missing, or its metadata could not be
    /// read. Open the project as-is (best-effort: see
    /// [`recovery_decision`]).
    NoAutosave,
}

/// Path-free outcome of comparing autosave and project mtimes; the pure
/// core behind [`recovery_decision`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryKind {
    /// Autosave present and strictly newer than the project.
    NewerAutosave,
    /// Autosave present but older than, or exactly as old as, the project.
    ProjectNewerOrEqual,
    /// No autosave mtime (`None`): nothing to recover. This dominates
    /// `NoProject` — with no autosave there is nothing to offer either way.
    NoAutosave,
    /// Autosave present but no project mtime (`None`): the project file
    /// is missing or unreadable, so the autosave is the only copy.
    NoProject,
}

/// Decide between an autosave and a project purely from their mtimes
/// (epoch milliseconds; `None` = missing/unreadable):
///
/// - autosave `None` (any project) → [`RecoveryKind::NoAutosave`]
/// - autosave `Some`, project `None` → [`RecoveryKind::NoProject`]
/// - both `Some` and autosave strictly newer → [`RecoveryKind::NewerAutosave`]
/// - both `Some` and autosave older/equal → [`RecoveryKind::ProjectNewerOrEqual`]
pub fn recovery_decision_from_mtimes(
    autosave_mtime: Option<u64>,
    project_mtime: Option<u64>,
) -> RecoveryKind {
    match (autosave_mtime, project_mtime) {
        (None, _) => RecoveryKind::NoAutosave,
        (Some(_), None) => RecoveryKind::NoProject,
        (Some(autosave), Some(project)) if autosave > project => RecoveryKind::NewerAutosave,
        (Some(_), Some(_)) => RecoveryKind::ProjectNewerOrEqual,
    }
}

/// The conventional autosave path for `project_path`.
///
/// Kept under this name for compatibility, but the canonical
/// implementation lives in [`project_io::autosave_path_for`] (IO owns
/// paths): this is a sibling `<stem>.autosave.oreel` with the final
/// extension replaced wholesale — `movie.oreel` → `movie.autosave.oreel`,
/// `movie.json` → `movie.autosave.oreel`, `movie` → `movie.autosave.oreel`.
/// ([`load_autosave_project`] parses it exactly like a project file.)
/// [`recovery_decision`] takes both paths explicitly, so callers with a
/// different layout need not use this helper.
///
/// Behaviour change vs. the original T729 version of this helper, which
/// inserted `.autosave` before the final extension and preserved it
/// (`movie.json` → `movie.autosave.json`, `movie` → `movie.autosave`):
/// unified on the T733 `project_io` convention so writers and recovery
/// can never disagree on where an autosave lives; results for `.json`
/// (and extensionless) projects differ from T729's original — callers
/// must not assume the old `.autosave.json` / bare `.autosave` names.
pub fn autosave_path_for_project(project_path: &Path) -> PathBuf {
    crate::project_io::autosave_path_for(project_path)
}

/// Epoch-millisecond mtime of `path`, or `None` when the file is
/// missing, its metadata/`modified()` fails, or the time is before the
/// epoch (unrepresentable here). Far-future times saturate at `u64::MAX`.
fn file_mtime_ms(path: &Path) -> Option<u64> {
    let modified = std::fs::metadata(path).ok()?.modified().ok()?;
    let since_epoch = modified.duration_since(UNIX_EPOCH).ok()?;
    Some(u64::try_from(since_epoch.as_millis()).unwrap_or(u64::MAX))
}

/// Decide whether opening `project_path` should offer its autosave at
/// `autosave_path`, by comparing filesystem mtimes via
/// [`recovery_decision_from_mtimes`]:
///
/// - autosave missing/unreadable → [`RecoveryDecision::NoAutosave`]
/// - autosave present, project missing/unreadable →
///   [`RecoveryDecision::Prompt`] with `project_mtime: 0` (the autosave
///   is the only copy left)
/// - autosave strictly newer than project → `Prompt`
/// - autosave older/equal → [`RecoveryDecision::UseProject`]
///
/// Best-effort: metadata errors never propagate and never panic; they
/// degrade as above — in particular an unreadable autosave counts as
/// absent rather than prompting with a file that could not be stat'ed.
/// Mtimes are truncated to milliseconds, and ties favour the project.
pub fn recovery_decision(project_path: &Path, autosave_path: &Path) -> RecoveryDecision {
    let autosave_mtime = file_mtime_ms(autosave_path);
    let project_mtime = file_mtime_ms(project_path);
    match recovery_decision_from_mtimes(autosave_mtime, project_mtime) {
        RecoveryKind::NoAutosave => RecoveryDecision::NoAutosave,
        RecoveryKind::ProjectNewerOrEqual => RecoveryDecision::UseProject,
        // NewerAutosave: both mtimes are `Some`. NoProject: project is
        // `None`, so `unwrap_or(0)` yields the documented `0` sentinel.
        RecoveryKind::NewerAutosave | RecoveryKind::NoProject => RecoveryDecision::Prompt {
            autosave_path: autosave_path.to_path_buf(),
            autosave_mtime: autosave_mtime.unwrap_or(0),
            project_mtime: project_mtime.unwrap_or(0),
        },
    }
}

/// Whether the autosave at `autosave_path` is stale for `project_path`:
/// it exists but the project itself is newer (or equally new) — exactly
/// [`RecoveryDecision::UseProject`], i.e. the
/// [`RecoveryKind::ProjectNewerOrEqual`] case. `false` when there is no
/// autosave and when recovery should be offered. Thin wrapper over
/// [`recovery_decision`] for callers that only need the stale check.
pub fn is_autosave_stale_for_project(project_path: &Path, autosave_path: &Path) -> bool {
    matches!(
        recovery_decision(project_path, autosave_path),
        RecoveryDecision::UseProject
    )
}

/// Load an autosave file as a typed project, exactly like a project
/// file: delegates to [`project_io::load_project_model`] (envelope or
/// bare-project documents; see its docs). Errors are the stringified
/// [`project_io::ProjectIoError`] (I/O failure such as a missing file,
/// or JSON that is neither shape), so callers need not depend on
/// `project_io`'s error type.
pub fn load_autosave_project(path: &Path) -> Result<model::ProjectFile, String> {
    project_io::load_project_model(path).map_err(|err| err.to_string())
}

/// Write `file` as the autosave for `project_path` and return the path
/// written.
///
/// The destination is the canonical [`project_io::autosave_path_for`]
/// (`<parent>/<stem>.autosave.oreel`, see [`autosave_path_for_project`])
/// — callers never hard-code an autosave name, so this can never
/// diverge from [`recovery_decision`]/[`load_autosave_project`]. The
/// write delegates to [`project_io::save_project_model`]: the file is
/// serialized first, then written atomically (temp sibling, sync,
/// rename; missing parent directories are created, and overwriting a
/// non-empty autosave first leaves a rolling `.bak` of its previous
/// content). Failures (e.g. the parent path is a regular file, so it
/// cannot be created/used as a directory) are returned as the
/// stringified `project_io::ProjectIoError`; nothing is recorded here —
/// pair with [`AutosaveState::record_write`], or use
/// [`AutosaveState::write_now`] to record only on success.
pub fn write_autosave(
    project_path: &Path,
    file: &model::ProjectFile,
) -> Result<PathBuf, String> {
    let autosave_path = project_io::autosave_path_for(project_path);
    project_io::save_project_model(&autosave_path, file).map_err(|err| err.to_string())?;
    Ok(autosave_path)
}

/// Raw-value form of [`write_autosave`]: write `value` verbatim (pretty
/// JSON) to the canonical autosave path for `project_path` via
/// [`project_io::save_project`], and return the path written.
///
/// Unlike the typed [`write_autosave`], no `ProjectFile` serialization,
/// envelope wrapping, or schema validation/gating happens — the value
/// is stored exactly as given (`save_project`'s atomic temp-write,
/// parent creation, and rolling-`.bak` behaviour are identical, as is
/// the stringified-error mapping). The caller is therefore responsible
/// for supplying a value [`load_autosave_project`] accepts (a current
/// `{version, project}` envelope or a bare project document); an
/// arbitrary value round-trips as JSON but will fail the typed load.
pub fn write_autosave_value(
    project_path: &Path,
    value: &serde_json::Value,
) -> Result<PathBuf, String> {
    let autosave_path = project_io::autosave_path_for(project_path);
    project_io::save_project(&autosave_path, value).map_err(|err| err.to_string())?;
    Ok(autosave_path)
}

/// Whether a regular-file autosave currently exists at the canonical
/// autosave path for `project_path`
/// ([`project_io::autosave_path_for`]).
///
/// Best-effort, mirroring [`recovery_decision`]: `false` when the file
/// is missing, when the canonical path exists but is not a regular file
/// (e.g. a directory), or when its metadata cannot be read — metadata
/// errors never propagate and never panic. (Symlinks are followed, via
/// `std::fs::metadata`, so a link to a regular file counts.) Like any
/// existence check this is subject to TOCTOU races; use
/// [`recovery_decision`] for the open-time prompt decision.
pub fn autosave_exists(project_path: &Path) -> bool {
    std::fs::metadata(project_io::autosave_path_for(project_path))
        .is_ok_and(|metadata| metadata.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_enabled_clean_and_300s() {
        let state = AutosaveState::new(1_000_000);
        assert_eq!(state.last_saved, 1_000_000);
        assert_eq!(state.last_saved_ms(), 1_000_000);
        assert!(!state.dirty);
        assert!(state.enabled);
        assert_eq!(state.interval_sec, 300);
        assert_eq!(DEFAULT_INTERVAL_SEC, 300);

        assert_eq!(
            AutosaveState::default(),
            AutosaveState {
                last_saved: 0,
                dirty: false,
                enabled: true,
                interval_sec: DEFAULT_INTERVAL_SEC,
            }
        );
    }

    #[test]
    fn with_interval_uses_custom_interval() {
        let state = AutosaveState::with_interval(500, 10);
        assert_eq!(state.last_saved, 500);
        assert_eq!(state.interval_sec, 10);
        assert!(state.enabled);
        assert!(!state.dirty);
    }

    #[test]
    fn clean_state_is_never_due() {
        let mut state = AutosaveState::new(0);
        assert!(!state.due(0));
        assert!(!state.due(299_999));
        assert!(!state.due(300_000));
        assert!(!state.due(10_000_000), "no edits, nothing to save");
        assert_eq!(state.next_due_in_sec(0), None);
        assert_eq!(state.next_due_in_sec(10_000_000), None);

        // Saving an already-clean state keeps it clean and not due.
        state.mark_saved(10_000_000);
        assert!(!state.dirty);
        assert!(!state.due(20_000_000));
        assert_eq!(state.next_due_in_sec(20_000_000), None);
    }

    #[test]
    fn dirty_becomes_due_exactly_at_default_interval() {
        let mut state = AutosaveState::new(0);
        state.mark_dirty();
        state.mark_dirty(); // idempotent
        assert!(state.dirty);

        assert!(!state.due(0));
        assert!(!state.due(299_999), "1ms before the deadline");
        assert!(state.due(300_000), "the boundary itself is due");
        assert!(state.due(300_001));
        assert!(state.due(9_999_999));
    }

    #[test]
    fn next_due_in_sec_counts_down_and_rounds_up() {
        let mut state = AutosaveState::new(0);
        state.mark_dirty();

        assert_eq!(state.next_due_in_sec(0), Some(300));
        // 299_999ms remain -> ceil to 300s, never a premature 0.
        assert_eq!(state.next_due_in_sec(1), Some(300));
        assert_eq!(state.next_due_in_sec(299_000), Some(1));
        assert_eq!(state.next_due_in_sec(299_999), Some(1));
        assert_eq!(state.next_due_in_sec(300_000), Some(0), "due now");
        assert_eq!(state.next_due_in_sec(600_000), Some(0), "overdue");

        // Fractional remainders round up with a custom interval too:
        // saved at 1_000, polled at 5_500 -> 5_500ms of 10_000ms remain.
        let mut custom = AutosaveState::with_interval(1_000, 10);
        custom.mark_dirty();
        assert_eq!(custom.next_due_in_sec(1_000), Some(10));
        assert_eq!(custom.next_due_in_sec(6_000), Some(5));
        assert_eq!(custom.next_due_in_sec(5_500), Some(6));
        assert_eq!(custom.next_due_in_sec(10_999), Some(1));
        assert_eq!(custom.next_due_in_sec(11_000), Some(0));
        assert!(!custom.due(10_999));
        assert!(custom.due(11_000));
    }

    #[test]
    fn disabled_blocks_due_but_retains_dirty() {
        let mut state = AutosaveState::new(0);
        state.set_enabled(false);
        state.mark_dirty();

        assert!(!state.due(300_000));
        assert!(!state.due(86_400_000), "a day later, still disabled");
        assert_eq!(state.next_due_in_sec(86_400_000), None);

        // Re-enabling resumes from the retained dirty flag and the
        // already-elapsed interval, so the next poll saves immediately.
        state.set_enabled(true);
        assert!(state.dirty);
        assert_eq!(state.next_due_in_sec(60_000), Some(240));
        assert!(!state.due(299_999));
        assert!(state.due(300_000));
        assert_eq!(state.next_due_in_sec(300_000), Some(0));
    }

    #[test]
    fn mark_saved_clears_dirty_and_restarts_interval() {
        let mut state = AutosaveState::new(0);
        state.mark_dirty();
        assert!(state.due(300_000));

        state.mark_saved(300_000);
        assert_eq!(state.last_saved, 300_000);
        assert_eq!(state.last_saved_ms(), 300_000);
        assert!(!state.dirty);
        assert!(!state.due(300_000));
        assert!(!state.due(10_000_000), "clean again, however late");

        // The next edit is due one full interval after this save.
        state.mark_dirty();
        assert_eq!(state.next_due_in_sec(300_000), Some(300));
        assert!(!state.due(599_999));
        assert_eq!(state.next_due_in_sec(599_999), Some(1));
        assert!(state.due(600_000));
    }

    #[test]
    fn mark_saved_while_disabled_still_records_the_save() {
        let mut state = AutosaveState::new(0);
        state.mark_dirty();
        state.set_enabled(false);

        state.mark_saved(123_456);
        assert_eq!(state.last_saved, 123_456);
        assert!(!state.dirty);

        // Enabling afterwards does not resurrect a due autosave: the
        // project is clean until the next edit.
        state.set_enabled(true);
        assert!(!state.due(423_456));
        state.mark_dirty();
        assert!(!state.due(423_455));
        assert!(state.due(423_456));
    }

    #[test]
    fn zero_interval_is_due_immediately_when_dirty() {
        let mut state = AutosaveState::with_interval(5_000, 0);
        assert!(!state.due(5_000), "still clean");
        assert_eq!(state.next_due_in_sec(5_000), None);

        state.mark_dirty();
        assert!(state.due(5_000));
        assert!(state.due(5_001));
        assert_eq!(state.next_due_in_sec(5_000), Some(0));

        state.set_enabled(false);
        assert!(!state.due(5_000), "disabled still wins over interval 0");
        assert_eq!(state.next_due_in_sec(5_000), None);
    }

    #[test]
    fn backwards_clock_counts_as_no_elapsed_time() {
        let mut state = AutosaveState::with_interval(10_000, 60);
        state.mark_dirty();

        assert_eq!(state.elapsed_ms(9_999), 0);
        assert_eq!(state.elapsed_ms(10_000), 0);
        assert_eq!(state.elapsed_ms(10_001), 1);
        assert!(!state.due(0));
        assert!(!state.due(9_999));
        assert_eq!(state.next_due_in_sec(9_999), Some(60));
        assert_eq!(state.next_due_in_sec(10_000), Some(60));
        assert!(!state.due(69_999));
        assert!(state.due(70_000));
    }

    #[test]
    fn set_interval_sec_applies_without_moving_last_saved() {
        let mut state = AutosaveState::new(0);
        state.mark_dirty();

        state.set_interval_sec(10);
        assert_eq!(state.last_saved, 0);
        assert!(state.dirty);
        assert_eq!(state.next_due_in_sec(0), Some(10));
        assert!(!state.due(9_999));
        assert!(state.due(10_000));

        // Lengthening the interval pushes the deadline back out.
        state.set_interval_sec(300);
        assert!(!state.due(10_000));
        assert!(state.due(300_000));
    }

    #[test]
    fn huge_interval_saturates_instead_of_overflowing() {
        let mut state = AutosaveState::with_interval(0, u64::MAX);
        state.mark_dirty();

        assert!(!state.due(1_000_000));
        assert_eq!(
            state.next_due_in_sec(0),
            Some(u64::MAX / 1000 + 1),
            "ceil of the saturated interval, with no overflow"
        );
        assert!(state.due(u64::MAX), "elapsed saturates to the same cap");
        assert_eq!(state.next_due_in_sec(u64::MAX), Some(0));
    }

    #[test]
    fn polling_lifecycle_open_edit_save_disable_reenable() {
        // Simulates the app loop: open, edit, poll until due, save,
        // disable autosave, edit (never due), re-enable (due at once,
        // since the interval since the last save already passed), save.
        let mut state = AutosaveState::new(0);
        assert!(!state.due(60_000), "freshly opened, clean");

        state.mark_dirty();
        assert!(!state.due(60_000));
        assert!(!state.due(299_999));
        assert!(state.due(300_000));
        state.mark_saved(300_000);
        assert!(!state.due(300_000), "just saved");

        state.set_enabled(false);
        state.mark_dirty();
        assert!(!state.due(900_000), "disabled autosave never fires");

        state.set_enabled(true);
        assert!(state.due(900_000));
        state.mark_saved(900_000);
        assert!(!state.due(900_000));
        assert!(!state.due(1_200_000), "clean until the next edit");
    }

    // --- Unix-seconds decision layer (should_autosave_now /
    // --- next_autosave_due_unix) over the millisecond core above.

    /// Realistic epoch baseline for the unix-layer tests: a save at
    /// unix second 1_700_000_000, in the millisecond units `due` uses.
    const UNIX_BASE_MS: u64 = 1_700_000_000_000;
    const UNIX_BASE: u64 = UNIX_BASE_MS / MS_PER_SEC;

    #[test]
    fn unix_layer_disabled_blocks_even_when_due() {
        let mut state = AutosaveState::new(UNIX_BASE_MS);
        state.mark_dirty();

        // Caller gate off: never due, however much time has passed.
        assert!(!should_autosave_now(&state, UNIX_BASE + 86_400, false));
        assert_eq!(next_autosave_due_unix(&state, false), None);

        // State gate off (via due): the caller's `true` cannot override it.
        state.set_enabled(false);
        assert!(!should_autosave_now(&state, UNIX_BASE + 86_400, true));
        assert_eq!(next_autosave_due_unix(&state, true), None);

        // Re-enabling both gates resumes the retained dirty state.
        state.set_enabled(true);
        assert!(should_autosave_now(&state, UNIX_BASE + 300, true));
    }

    #[test]
    fn unix_layer_clean_is_never_due() {
        let state = AutosaveState::new(UNIX_BASE_MS);

        assert!(!should_autosave_now(&state, UNIX_BASE, true));
        assert!(!should_autosave_now(&state, UNIX_BASE + 300, true));
        assert!(!should_autosave_now(&state, UNIX_BASE + 86_400, true));
        assert_eq!(next_autosave_due_unix(&state, true), None);
    }

    #[test]
    fn unix_layer_dirty_before_and_after_interval() {
        let mut state = AutosaveState::new(UNIX_BASE_MS);
        state.mark_dirty();

        // Before the interval: not due; identical to the ms core due().
        assert!(!should_autosave_now(&state, UNIX_BASE, true));
        assert!(!should_autosave_now(&state, UNIX_BASE + 299, true));
        assert_eq!(
            should_autosave_now(&state, UNIX_BASE + 299, true),
            state.due((UNIX_BASE + 299) * MS_PER_SEC),
        );

        // At (boundary included) and after the interval: due, like due().
        assert!(should_autosave_now(&state, UNIX_BASE + 300, true));
        assert!(should_autosave_now(&state, UNIX_BASE + 301, true));
        assert!(should_autosave_now(&state, UNIX_BASE + 3_600, true));
        assert_eq!(
            should_autosave_now(&state, UNIX_BASE + 3_600, true),
            state.due((UNIX_BASE + 3_600) * MS_PER_SEC),
        );
    }

    #[test]
    fn unix_layer_never_saved_dirty_is_due_immediately() {
        // Default state: last_saved == 0 sentinel, never saved.
        let mut state = AutosaveState::default();
        assert_eq!(state.last_save_unix(), 0);
        state.mark_dirty();

        assert!(
            should_autosave_now(&state, 0, true),
            "no previous save to wait an interval from"
        );
        assert!(should_autosave_now(&state, 1, true));
        assert!(should_autosave_now(&state, UNIX_BASE, true));

        // Still gated: disabled caller, and clean, both block.
        assert!(!should_autosave_now(&state, UNIX_BASE, false));
        let clean_never_saved = AutosaveState::default();
        assert!(!should_autosave_now(&clean_never_saved, UNIX_BASE, true));

        // Nominal next-due math for the sentinel: 0 + DEFAULT_INTERVAL_SEC.
        assert_eq!(
            next_autosave_due_unix(&state, true),
            Some(DEFAULT_INTERVAL_SEC)
        );
    }

    #[test]
    fn unix_layer_backward_clock_is_due_when_dirty() {
        let mut state = AutosaveState::new(UNIX_BASE_MS);
        state.mark_dirty();

        // Clock jumped back: fail-safe due now. This intentionally
        // differs from due(now_ms), where the same instant counts as
        // zero elapsed and is not due.
        assert!(!state.due((UNIX_BASE - 1) * MS_PER_SEC));
        assert!(should_autosave_now(&state, UNIX_BASE - 1, true));
        assert!(should_autosave_now(&state, UNIX_BASE - 3_600, true));

        // The fail-safe does not override the dirty/enabled gates.
        let clean = AutosaveState::new(UNIX_BASE_MS);
        assert!(!should_autosave_now(&clean, UNIX_BASE - 1, true));
        assert!(!should_autosave_now(&state, UNIX_BASE - 1, false));

        // Same second is not backwards: the normal due() rule applies.
        assert!(!should_autosave_now(&state, UNIX_BASE, true));
        assert!(should_autosave_now(&state, UNIX_BASE + 300, true));
    }

    #[test]
    fn unix_layer_next_due_math_and_mark_saved_at() {
        let mut state = AutosaveState::new(UNIX_BASE_MS);
        state.mark_dirty();
        assert_eq!(
            next_autosave_due_unix(&state, true),
            Some(UNIX_BASE + DEFAULT_INTERVAL_SEC)
        );

        // Custom interval shifts the nominal deadline accordingly.
        let mut custom = AutosaveState::with_interval(UNIX_BASE_MS, 60);
        custom.mark_dirty();
        assert_eq!(next_autosave_due_unix(&custom, true), Some(UNIX_BASE + 60));
        assert!(!should_autosave_now(&custom, UNIX_BASE + 59, true));
        assert!(should_autosave_now(&custom, UNIX_BASE + 60, true));

        // mark_saved_at integrates with mark_saved: baselines in ms,
        // clears dirty, and restarts the interval from the unix time.
        custom.mark_saved_at(UNIX_BASE + 60);
        assert_eq!(custom.last_saved, UNIX_BASE_MS + 60_000);
        assert_eq!(custom.last_save_unix(), UNIX_BASE + 60);
        assert!(!custom.dirty);
        assert_eq!(next_autosave_due_unix(&custom, true), None);
        assert!(!should_autosave_now(&custom, UNIX_BASE + 86_400, true));

        custom.mark_dirty();
        assert!(!should_autosave_now(&custom, UNIX_BASE + 119, true));
        assert!(should_autosave_now(&custom, UNIX_BASE + 120, true));
        assert_eq!(
            next_autosave_due_unix(&custom, true),
            Some(UNIX_BASE + 120)
        );
    }

    #[test]
    fn unix_layer_next_due_saturates_instead_of_overflowing() {
        // Last save near the top of the range plus a huge interval:
        // the deadline saturates at u64::MAX rather than wrapping.
        let mut state = AutosaveState::with_interval(u64::MAX, u64::MAX);
        state.mark_dirty();
        assert_eq!(next_autosave_due_unix(&state, true), Some(u64::MAX));
    }

    /// Unique directory under the OS temp dir for one test, mirroring
    /// the `render_cache_panel` test helper (pid + nanosecond stamp).
    fn temp_test_dir(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "openreel-autosave-test-{tag}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("create test temp dir");
        dir
    }

    #[test]
    fn recovery_kind_mtime_matrix() {
        use RecoveryKind::*;

        // No autosave dominates, whatever the project side is.
        assert_eq!(recovery_decision_from_mtimes(None, None), NoAutosave);
        assert_eq!(recovery_decision_from_mtimes(None, Some(10)), NoAutosave);
        assert_eq!(recovery_decision_from_mtimes(None, Some(0)), NoAutosave);

        // Autosave present, project missing/unreadable.
        assert_eq!(recovery_decision_from_mtimes(Some(10), None), NoProject);
        assert_eq!(recovery_decision_from_mtimes(Some(0), None), NoProject);

        // Both present: strictly newer autosave prompts a comparison;
        // older or exactly equal favours the project.
        assert_eq!(
            recovery_decision_from_mtimes(Some(11), Some(10)),
            NewerAutosave
        );
        assert_eq!(
            recovery_decision_from_mtimes(Some(u64::MAX), Some(0)),
            NewerAutosave
        );
        assert_eq!(
            recovery_decision_from_mtimes(Some(10), Some(10)),
            ProjectNewerOrEqual,
            "a tie favours the project"
        );
        assert_eq!(
            recovery_decision_from_mtimes(Some(0), Some(0)),
            ProjectNewerOrEqual
        );
        assert_eq!(
            recovery_decision_from_mtimes(Some(9), Some(10)),
            ProjectNewerOrEqual
        );
    }

    #[test]
    fn autosave_path_replaces_final_extension_with_autosave_oreel() {
        // Unification (T756): autosave_path_for_project delegates to the
        // canonical project_io::autosave_path_for (T733), superseding
        // T729's insert-before-extension convention — so `.json` and
        // extensionless inputs now also land on `.autosave.oreel`
        // (previously `movie.autosave.json` / `movie.autosave`).
        assert_eq!(
            autosave_path_for_project(Path::new("movie.oreel")),
            PathBuf::from("movie.autosave.oreel")
        );
        assert_eq!(
            autosave_path_for_project(Path::new("movie.json")),
            PathBuf::from("movie.autosave.oreel")
        );
        assert_eq!(
            autosave_path_for_project(Path::new("movie")),
            PathBuf::from("movie.autosave.oreel")
        );
        assert_eq!(
            autosave_path_for_project(Path::new("archive.tar.oreel")),
            PathBuf::from("archive.tar.autosave.oreel")
        );
        let nested = PathBuf::from("shows").join("movie.oreel");
        assert_eq!(
            autosave_path_for_project(&nested),
            PathBuf::from("shows").join("movie.autosave.oreel")
        );
    }

    #[test]
    fn autosave_path_for_project_matches_project_io_autosave_path_for() {
        // Cross-module consistency (T756 unification): the autosave-side
        // helper must agree with the canonical project_io path for every
        // sample shape, so writing and recovery never diverge.
        let samples = [
            PathBuf::from("movie.oreel"),
            PathBuf::from("movie.json"),
            PathBuf::from("movie"),
            PathBuf::from("shows").join("movie.oreel"),
            PathBuf::from("shows").join("movie.json"),
            PathBuf::from("shows").join("movie"),
        ];
        for sample in &samples {
            assert_eq!(
                autosave_path_for_project(sample),
                crate::project_io::autosave_path_for(sample),
                "sample path {sample:?} must agree across modules"
            );
        }
    }

    #[test]
    fn recovery_decision_with_missing_files() {
        let dir = temp_test_dir("missing");
        let project = dir.join("movie.oreel");
        let autosave = autosave_path_for_project(&project);

        // Neither file: nothing to recover, and nothing stale.
        assert_eq!(recovery_decision(&project, &autosave), RecoveryDecision::NoAutosave);
        assert!(!is_autosave_stale_for_project(&project, &autosave));

        // Project only: still no autosave to offer.
        std::fs::write(&project, b"{}").unwrap();
        assert_eq!(recovery_decision(&project, &autosave), RecoveryDecision::NoAutosave);
        assert!(!is_autosave_stale_for_project(&project, &autosave));

        // Autosave only: it is the only copy left, so prompt with the
        // documented `project_mtime: 0` sentinel. (Deterministic
        // regardless of filesystem timestamp granularity.)
        let autosave_only = dir.join("gone.oreel");
        let autosave_path = autosave_path_for_project(&autosave_only);
        std::fs::write(&autosave_path, b"{}").unwrap();
        let autosave_mtime = file_mtime_ms(&autosave_path).unwrap();
        assert!(autosave_mtime > 0);
        assert_eq!(
            recovery_decision(&autosave_only, &autosave_path),
            RecoveryDecision::Prompt {
                autosave_path: autosave_path.clone(),
                autosave_mtime,
                project_mtime: 0,
            }
        );
        assert!(!is_autosave_stale_for_project(&autosave_only, &autosave_path));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn recovery_decision_both_present_matches_mtime_comparison() {
        let dir = temp_test_dir("both-present");
        let project = dir.join("movie.oreel");
        let autosave = autosave_path_for_project(&project);
        std::fs::write(&project, b"{}").unwrap();
        std::fs::write(&autosave, b"{}").unwrap();

        // Derive the expectation from the files' actual mtimes (their
        // order depends on timestamp granularity), then check the fs
        // wrapper agrees with the pure core wired to the same values.
        let autosave_mtime = file_mtime_ms(&autosave).unwrap();
        let project_mtime = file_mtime_ms(&project).unwrap();
        let expected = match recovery_decision_from_mtimes(
            Some(autosave_mtime),
            Some(project_mtime),
        ) {
            RecoveryKind::NewerAutosave => RecoveryDecision::Prompt {
                autosave_path: autosave.clone(),
                autosave_mtime,
                project_mtime,
            },
            RecoveryKind::ProjectNewerOrEqual => RecoveryDecision::UseProject,
            kind => panic!("both files present, unexpected kind: {kind:?}"),
        };
        assert_eq!(recovery_decision(&project, &autosave), expected);
        assert_eq!(
            is_autosave_stale_for_project(&project, &autosave),
            expected == RecoveryDecision::UseProject
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_autosave_project_round_trips_and_rejects_bad_files() {
        let dir = temp_test_dir("load");
        let project = dir.join("movie.oreel");
        let autosave = autosave_path_for_project(&project);

        // Written with project_io's typed save, read back through the
        // autosave loader: the same typed model comes back.
        let file =
            crate::project_io::default_project_file(crate::welcome::NewProjectSpec::horizontal());
        crate::project_io::save_project_model(&autosave, &file).unwrap();
        assert_eq!(load_autosave_project(&autosave).unwrap(), file);

        // Missing and malformed autosaves are string errors, not panics.
        let missing = load_autosave_project(&dir.join("missing.autosave.oreel"))
            .expect_err("missing autosave must fail");
        assert!(!missing.is_empty());
        let bad_path = dir.join("bad.autosave.oreel");
        std::fs::write(&bad_path, b"not json").unwrap();
        let bad = load_autosave_project(&bad_path).expect_err("invalid JSON must fail");
        assert!(!bad.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    // --- Write path (write_autosave / write_autosave_value /
    // --- autosave_exists / record_write / write_now).

    #[test]
    fn record_write_updates_last_save_via_getters_and_clears_dirty() {
        let mut state = AutosaveState::with_interval(1_000, 60);
        state.mark_dirty();
        assert!(state.dirty);
        assert_eq!(state.last_saved_ms(), 1_000);
        assert_eq!(state.last_save_unix(), 1);

        state.record_write(61_000);

        // Same bookkeeping as mark_saved(now_ms) — milliseconds as-is,
        // not the unix-seconds conversion of mark_saved_at.
        assert_eq!(state.last_saved, 61_000);
        assert_eq!(state.last_saved_ms(), 61_000);
        assert_eq!(state.last_save_unix(), 61);
        assert!(!state.dirty);
        assert_eq!(state.elapsed_ms(61_000), 0);
        assert!(!state.due(61_000 + 86_400_000), "clean until the next edit");
        assert_eq!(state.interval_sec, 60, "interval is untouched");
        assert!(state.enabled, "enabled is untouched");
    }

    #[test]
    fn write_autosave_creates_file_at_canonical_path_and_round_trips() {
        let dir = temp_test_dir("write");
        let project = dir.join("movie.oreel");
        let canonical = crate::project_io::autosave_path_for(&project);
        assert!(!autosave_exists(&project), "nothing written yet");
        assert!(!canonical.exists());

        let file =
            crate::project_io::default_project_file(crate::welcome::NewProjectSpec::horizontal());
        let written = write_autosave(&project, &file).unwrap();

        assert_eq!(written, canonical);
        assert_eq!(written, autosave_path_for_project(&project));
        assert!(written.is_file());
        assert!(autosave_exists(&project));
        // Typed round-trip through the recovery loader (same pattern
        // as load_autosave_project_round_trips_and_rejects_bad_files).
        assert_eq!(load_autosave_project(&written).unwrap(), file);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_autosave_value_writes_raw_value_at_canonical_path() {
        let dir = temp_test_dir("write-value");
        let project = dir.join("movie.oreel");
        let canonical = crate::project_io::autosave_path_for(&project);

        // The serialized typed file is a valid loadable envelope, so
        // the raw write must load back to the same typed model.
        let file =
            crate::project_io::default_project_file(crate::welcome::NewProjectSpec::horizontal());
        let value = serde_json::to_value(&file).unwrap();
        let written = write_autosave_value(&project, &value).unwrap();
        assert_eq!(written, canonical);
        assert!(autosave_exists(&project));
        assert_eq!(load_autosave_project(&written).unwrap(), file);

        // An arbitrary value is stored verbatim (no envelope/schema
        // processing): it parses back as JSON, even though the typed
        // loader need not accept it.
        let raw_project = dir.join("raw.oreel");
        let raw_value: serde_json::Value =
            serde_json::from_str("{\"custom\":true,\"n\":1}").unwrap();
        let raw_written = write_autosave_value(&raw_project, &raw_value).unwrap();
        assert_eq!(raw_written, crate::project_io::autosave_path_for(&raw_project));
        let stored: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&raw_written).unwrap()).unwrap();
        assert_eq!(stored, raw_value);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn autosave_exists_reports_only_regular_files() {
        let dir = temp_test_dir("exists");
        let project = dir.join("movie.oreel");
        let canonical = crate::project_io::autosave_path_for(&project);

        assert!(!autosave_exists(&project), "missing autosave");

        // A directory at the canonical path is not an autosave file.
        std::fs::create_dir_all(&canonical).unwrap();
        assert!(!autosave_exists(&project), "a directory is not a file");
        std::fs::remove_dir(&canonical).unwrap();

        let file =
            crate::project_io::default_project_file(crate::welcome::NewProjectSpec::horizontal());
        write_autosave(&project, &file).unwrap();
        assert!(autosave_exists(&project), "the written regular file");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_now_writes_then_records_only_on_success() {
        let dir = temp_test_dir("write-now");
        let project = dir.join("movie.oreel");
        let file =
            crate::project_io::default_project_file(crate::welcome::NewProjectSpec::horizontal());

        let mut state = AutosaveState::with_interval(1_000, 60);
        state.mark_dirty();
        let written = state.write_now(&project, &file, 61_000).unwrap();

        assert_eq!(written, crate::project_io::autosave_path_for(&project));
        assert!(autosave_exists(&project));
        assert_eq!(load_autosave_project(&written).unwrap(), file);
        assert_eq!(state.last_saved_ms(), 61_000);
        assert!(!state.dirty);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_failure_when_parent_is_a_file_leaves_state_untouched() {
        let dir = temp_test_dir("write-failure");
        // A regular file where a directory would be needed: the
        // project (and hence its autosave) lives "under" it, so the
        // atomic save's parent creation/use must fail.
        let blocker = dir.join("blocker");
        std::fs::write(&blocker, b"not a directory").unwrap();
        let project = blocker.join("movie.oreel");
        assert!(!autosave_exists(&project));

        let file =
            crate::project_io::default_project_file(crate::welcome::NewProjectSpec::horizontal());

        // The free write functions surface the failure as Err(String).
        let typed_err = write_autosave(&project, &file).expect_err("parent is a file");
        assert!(!typed_err.is_empty());
        let raw_value = serde_json::to_value(&file).unwrap();
        let raw_err =
            write_autosave_value(&project, &raw_value).expect_err("parent is a file");
        assert!(!raw_err.is_empty());

        // write_now propagates the failure without recording a write.
        let mut state = AutosaveState::with_interval(1_000, 60);
        state.mark_dirty();
        let before = state;
        let err = state
            .write_now(&project, &file, 999_000)
            .expect_err("parent is a file must fail");
        assert!(!err.is_empty());
        assert_eq!(state, before, "failed write must not touch the state");
        assert_eq!(state.last_saved_ms(), 1_000);
        assert!(state.dirty, "still dirty so a later poll can retry");
        assert!(!autosave_exists(&project));

        let _ = std::fs::remove_dir_all(&dir);
    }

    // --- Background worker seam (spawn_autosave_worker). ---
    //
    // Short intervals on purpose: with `interval_ms = 50` the worker's
    // `interval_sec` floors to 1 (see `worker_interval_sec`), but the
    // first dirty save is due immediately via the never-saved sentinel
    // branch of `should_autosave_now`, so every wait below is bounded
    // well inside its 2s timeout on a healthy machine. Every handle is
    // shut down (or, on assertion failure, dropped — which only
    // requests stop) so no test can leak a running worker.

    /// Poll `cond` every 10ms until it holds or `timeout_ms` elapses;
    /// returns whether it held. Test-side timeout loop for worker waits.
    fn wait_until(timeout_ms: u64, cond: impl Fn() -> bool) -> bool {
        let deadline =
            std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
        loop {
            if cond() {
                return true;
            }
            if std::time::Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    #[test]
    fn worker_interval_sec_ceils_to_seconds_with_1s_floor() {
        assert_eq!(worker_interval_sec(0), 1, "floor is 1s, even for 0");
        assert_eq!(worker_interval_sec(1), 1);
        assert_eq!(worker_interval_sec(50), 1, "sub-second collapses to 1s");
        assert_eq!(worker_interval_sec(1000), 1);
        assert_eq!(worker_interval_sec(1001), 2, "ceil, not truncation");
        assert_eq!(
            worker_interval_sec(300_000),
            DEFAULT_INTERVAL_SEC,
            "whole-second budgets pass through unchanged"
        );
    }

    /// One `(input, clamped)` row of the interval-clamp table.
    type ClampIntervalCase = (i64, i64);

    #[test]
    fn clamp_autosave_interval_sec_table() {
        assert_eq!(AUTOSAVE_INTERVAL_MIN_SEC, 60);
        assert_eq!(AUTOSAVE_INTERVAL_MAX_SEC, 1800);
        assert!(
            (AUTOSAVE_INTERVAL_MIN_SEC..=AUTOSAVE_INTERVAL_MAX_SEC)
                .contains(&(DEFAULT_INTERVAL_SEC as i64)),
            "the 300s default stays inside the configurable range"
        );

        // (input, clamped): below/at/above both bounds, negatives,
        // zero, and values far past either end (i64 extremes included
        // so no arithmetic on the input can overflow).
        let cases: &[ClampIntervalCase] = &[
            (i64::MIN, 60),
            (-3_600, 60),
            (-1, 60),
            (0, 60),
            (1, 60),
            (59, 60),
            (60, 60),
            (61, 61),
            (300, 300),
            (1_799, 1_799),
            (1800, 1800),
            (1801, 1800),
            (86_400, 1800),
            (i64::MAX, 1800),
        ];
        for &(secs, expected) in cases {
            assert_eq!(
                clamp_autosave_interval_sec(secs),
                expected,
                "clamp_autosave_interval_sec({secs})"
            );
        }
    }

    /// One `(input, expected)` duration-pair row for the sanitize
    /// and next-tick-delay tables.
    type DurationCase = (Duration, Duration);

    #[test]
    fn sanitize_and_next_tick_delay_are_pure_and_bounded() {
        // Sanitization (settings path): zero/tiny -> 60s minimum,
        // huge -> 1800s maximum, in-range whole seconds unchanged.
        let sanitize_cases: &[DurationCase] = &[
            (Duration::ZERO, Duration::from_secs(60)),
            (Duration::from_millis(100), Duration::from_secs(60)),
            (Duration::from_secs(59), Duration::from_secs(60)),
            (Duration::from_secs(60), Duration::from_secs(60)),
            (
                Duration::from_secs(DEFAULT_INTERVAL_SEC),
                Duration::from_secs(300),
            ),
            (Duration::from_secs(1800), Duration::from_secs(1800)),
            (Duration::from_secs(1801), Duration::from_secs(1800)),
            (Duration::from_secs(u64::MAX), Duration::from_secs(1800)),
        ];
        for &(interval, expected) in sanitize_cases {
            assert_eq!(
                sanitize_autosave_interval(interval),
                expected,
                "sanitize_autosave_interval({interval:?})"
            );
        }

        // Loop slice (poll delay): never zero (no busy loop), never
        // more than one WORKER_POLL_MS chunk (shutdown stays prompt),
        // and a sub-chunk pacing interval ticks at its own length.
        // This pure table replaces a timing test, which would have to
        // wait out a real clamped (>= 60s) interval.
        let poll = Duration::from_millis(WORKER_POLL_MS);
        let tick_cases: &[DurationCase] = &[
            (Duration::ZERO, poll),
            (Duration::from_millis(50), Duration::from_millis(50)),
            (Duration::from_millis(100), poll),
            (Duration::from_secs(60), poll),
            (Duration::from_secs(DEFAULT_INTERVAL_SEC), poll),
            (Duration::from_secs(u64::MAX), poll),
        ];
        for &(interval, expected) in tick_cases {
            let delay = next_tick_delay(interval);
            assert_eq!(delay, expected, "next_tick_delay({interval:?})");
            assert!(!delay.is_zero(), "never a busy loop: {interval:?}");
            assert!(delay <= poll, "never past one poll chunk: {interval:?}");
        }
    }

    #[test]
    fn worker_with_interval_sanitizes_snapshot_and_shuts_down_promptly() {
        // The pre-seeded shared snapshot carries the sanitized
        // pacing interval, so these assertions need no due-timing
        // wait (a clamped interval is >= 60s by design); shutdown
        // promptness is the one timing property exercised, proving
        // the loop slices polls instead of sleeping out the interval.
        for (interval, expected_sec) in [
            (Duration::ZERO, 60),
            (Duration::from_millis(100), 60),
            (Duration::from_secs(DEFAULT_INTERVAL_SEC), 300),
            (Duration::from_secs(999_999), 1800),
        ] {
            let handle = spawn_autosave_worker_with_interval(
                || -> Result<(), String> { Ok(()) },
                interval,
            );
            assert_eq!(
                handle.state_snapshot().interval_sec,
                expected_sec,
                "sanitized interval for {interval:?}"
            );
            let started = std::time::Instant::now();
            handle.shutdown();
            assert!(
                started.elapsed() < std::time::Duration::from_secs(2),
                "shutdown must slice polls, not wait out {interval:?}"
            );
        }
    }

    #[test]
    fn worker_saves_after_mark_dirty_within_timeout() {
        use std::sync::atomic::AtomicUsize;

        let calls = Arc::new(AtomicUsize::new(0));
        let writer_calls = Arc::clone(&calls);
        let handle = spawn_autosave_worker(
            move || -> Result<(), String> {
                writer_calls.fetch_add(1, Ordering::SeqCst);
                Ok(())
            },
            50,
        );

        // Clean worker: several poll chunks pass with no write.
        std::thread::sleep(std::time::Duration::from_millis(250));
        assert_eq!(calls.load(Ordering::SeqCst), 0, "clean means no writes");
        assert_eq!(
            handle.state_snapshot().interval_sec,
            1,
            "50ms budget floors to a 1s due interval (first save exempt)"
        );

        handle.mark_dirty();
        assert!(
            wait_until(2000, || calls.load(Ordering::SeqCst) >= 1),
            "dirty worker must call the writer within 2s"
        );
        assert!(
            wait_until(2000, || !handle.state_snapshot().dirty),
            "successful write clears dirty in the published snapshot"
        );
        let snapshot = handle.state_snapshot();
        assert!(snapshot.last_saved > 0, "save recorded in ms: {snapshot:?}");
        assert!(snapshot.enabled);

        handle.shutdown();
    }

    #[test]
    fn worker_disabled_never_calls_writer_until_reenabled() {
        use std::sync::atomic::AtomicUsize;

        let calls = Arc::new(AtomicUsize::new(0));
        let writer_calls = Arc::clone(&calls);
        let handle = spawn_autosave_worker(
            move || -> Result<(), String> {
                writer_calls.fetch_add(1, Ordering::SeqCst);
                Ok(())
            },
            50,
        );

        // Disable first, then dirty: however the polls interleave, the
        // worker must never write while disabled.
        handle.set_enabled(false);
        handle.mark_dirty();
        std::thread::sleep(std::time::Duration::from_millis(350));
        assert_eq!(
            calls.load(Ordering::SeqCst),
            0,
            "disabled worker must not call the writer"
        );
        let snapshot = handle.state_snapshot();
        assert!(!snapshot.enabled);
        assert!(snapshot.dirty, "dirty is retained while disabled");

        // Re-enabling resumes from the retained dirty flag and saves.
        handle.set_enabled(true);
        assert!(
            wait_until(2000, || calls.load(Ordering::SeqCst) >= 1),
            "re-enabled worker must save the retained dirty state within 2s"
        );

        handle.shutdown();
    }

    #[test]
    fn worker_failed_write_keeps_dirty_and_retries_paced_not_hot_spin() {
        use std::sync::atomic::AtomicUsize;

        let calls = Arc::new(AtomicUsize::new(0));
        let writer_calls = Arc::clone(&calls);
        // 1000ms retry pacing: easily observable, still fits the 2s waits.
        let handle = spawn_autosave_worker(
            move || -> Result<(), String> {
                writer_calls.fetch_add(1, Ordering::SeqCst);
                Err("boom".to_string())
            },
            1000,
        );

        handle.mark_dirty();
        assert!(
            wait_until(2000, || calls.load(Ordering::SeqCst) >= 1),
            "first (immediately due) attempt within 2s"
        );
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "retry is paced by interval_ms, not retried on the next poll"
        );
        assert!(
            handle.state_snapshot().dirty,
            "failed write keeps the project dirty"
        );
        assert!(
            wait_until(2000, || calls.load(Ordering::SeqCst) >= 2),
            "paced retry attempts again within 2s"
        );
        assert!(handle.state_snapshot().dirty, "still dirty after failures");

        handle.shutdown();
    }

    #[test]
    fn worker_shutdown_joins_promptly() {
        let handle = spawn_autosave_worker(|| -> Result<(), String> { Ok(()) }, 50);
        let started = std::time::Instant::now();
        handle.shutdown();
        let elapsed = started.elapsed();
        assert!(
            elapsed < std::time::Duration::from_secs(2),
            "shutdown must join promptly (one 100ms poll chunk + slack), took {elapsed:?}"
        );
    }

    #[test]
    fn worker_mark_saved_suppresses_pending_autosave_write() {
        use std::sync::atomic::AtomicUsize;

        let calls = Arc::new(AtomicUsize::new(0));
        let writer_calls = Arc::clone(&calls);
        let handle = spawn_autosave_worker(
            move || -> Result<(), String> {
                writer_calls.fetch_add(1, Ordering::SeqCst);
                Ok(())
            },
            50,
        );

        assert!(!handle.needs_autosave(), "fresh worker is clean");
        // Let clean polls pass so the worker is parked in its sleep
        // chunk, then dirty + manual-save back to back: the queued
        // mark must be applied before any due check writes.
        std::thread::sleep(std::time::Duration::from_millis(250));
        handle.mark_dirty();
        assert!(handle.needs_autosave(), "edit pending autosave");
        handle.mark_saved();
        assert!(!handle.needs_autosave(), "manual save clears the demand");
        let snapshot = handle.state_snapshot();
        assert!(!snapshot.dirty, "snapshot reflects the manual save");
        assert!(
            snapshot.last_saved > 0,
            "save recorded at now: {snapshot:?}"
        );

        // Several poll chunks: the worker consumes the mark and must
        // not write what was just saved manually. (If its private
        // dirty flag survived, the never-saved sentinel would make
        // it due immediately and this counter would move.)
        std::thread::sleep(std::time::Duration::from_millis(350));
        assert_eq!(
            calls.load(Ordering::SeqCst),
            0,
            "manual save must suppress the pending autosave write"
        );
        assert!(!handle.state_snapshot().dirty);
        assert!(!handle.needs_autosave());

        // The worker is still alive and functional: a later edit
        // autosaves normally (paced 1s from the manual save).
        handle.mark_dirty();
        assert!(handle.needs_autosave());
        assert!(
            wait_until(3000, || calls.load(Ordering::SeqCst) >= 1),
            "edit after the manual save must autosave again"
        );

        handle.shutdown();
    }

    #[test]
    fn worker_clear_pending_drops_demand_without_recording_save() {
        use std::sync::atomic::AtomicUsize;

        let calls = Arc::new(AtomicUsize::new(0));
        let writer_calls = Arc::clone(&calls);
        let handle = spawn_autosave_worker(
            move || -> Result<(), String> {
                writer_calls.fetch_add(1, Ordering::SeqCst);
                Ok(())
            },
            50,
        );

        // Park in a clean sleep chunk (as above), then dirty and
        // immediately clear the pending demand.
        std::thread::sleep(std::time::Duration::from_millis(250));
        handle.mark_dirty();
        assert!(handle.needs_autosave());
        handle.clear_pending();
        assert!(!handle.needs_autosave(), "clear drops the demand at once");
        let snapshot = handle.state_snapshot();
        assert!(!snapshot.dirty);
        assert_eq!(
            snapshot.last_saved, 0,
            "clear_pending records no save (never-saved sentinel kept)"
        );

        // Worker consumption must clear its private dirty flag too:
        // with last_saved still 0, a leftover dirty would be due
        // immediately via the sentinel branch and would write here.
        std::thread::sleep(std::time::Duration::from_millis(350));
        assert_eq!(
            calls.load(Ordering::SeqCst),
            0,
            "cleared demand must not write"
        );
        let snapshot = handle.state_snapshot();
        assert!(!snapshot.dirty);
        assert_eq!(snapshot.last_saved, 0, "still no save recorded");

        // Sentinel preserved: the next edit is again due immediately.
        handle.mark_dirty();
        assert!(handle.needs_autosave());
        assert!(
            wait_until(2000, || calls.load(Ordering::SeqCst) >= 1),
            "edit after clear_pending autosaves (immediately: never saved)"
        );

        handle.shutdown();
    }
}
