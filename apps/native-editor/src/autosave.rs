//! Autosave scheduling state for the native editor (T567).
//!
//! Pure, poll-driven logic: this module owns no timer, spawns no thread,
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

/// Default autosave interval in seconds (5 minutes).
pub const DEFAULT_INTERVAL_SEC: u64 = 300;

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
}
