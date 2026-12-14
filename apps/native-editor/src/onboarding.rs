//! First-run onboarding state machine (T908): pure value, no egui.
//!
//! Persistence seam is serde only — [`OnboardingState`] derives
//! `Serialize`/`Deserialize` so `settings.rs` can embed it later;
//! this module performs no I/O and `settings.rs` is untouched here.
//! The integrator wiring note at the bottom shows the exact
//! `settings.rs` addition that is still needed.
//!
//! # Web parity (what each step mirrors)
//!
//! The web app has no linear wizard: it has the welcome home, the
//! desktop-only PathBand (`status: unseen | in-progress | done |
//! skipped`, `apps/web/src/stores/onboarding-store.ts:15`), and
//! separate sub-views. This native machine linearizes the same
//! concepts into one resumable sequence
//! ([`ONBOARDING_STEPS`]):
//!
//! | Native step | Web counterpart (file:line) |
//! |---|---|
//! | [`OnboardingStep::Welcome`] | Welcome home + PathBand landing: `ViewMode::home` (`WelcomeScreen.tsx:175`), "From idea to export." (`WelcomeScreen.tsx:427`), band heading "How do you want to start?" + tiles `ai`/`learn`/`pro` (`PathBand.tsx:29-48,167-169`) |
//! | [`OnboardingStep::Format`] | Format cards Vertical/Horizontal/Square (`WelcomeScreen.tsx:76-104`), "Pick a format and start creating." (`WelcomeScreen.tsx:439`); choosing one retires the band via `skip("format")` (`WelcomeScreen.tsx:259`) |
//! | [`OnboardingStep::Templates`] | `ViewMode::templates` sub-view (`WelcomeScreen.tsx:175,336-363`), header "Templates" (`WelcomeScreen.tsx:351-353`), "Browse templates" button (`WelcomeScreen.tsx:553`) |
//! | [`OnboardingStep::Shortcuts`] | ProRow "Keys" keymap section (`ProRow.tsx:121-124,132`, heading "Set it up your way." `ProRow.tsx:117-119`) |
//! | [`OnboardingStep::Done`] | `markDone()` -> `status: "done"` (`onboarding-store.ts:208-215`); the band gate shows only for `unseen` (`useOnboardingGate.ts:25-28`, audit row 9) |
//!
//! Audit: `ci-logs/ONBOARDING-PARITY-AUDIT.md` rows 7/9 and P1 items
//! 4-5 (skip-on-startup preference + PathBand/store parity).
//!
//! # Semantics (pinned by the tests below)
//!
//! * [`OnboardingState::advance`] marks the current step completed
//!   (no duplicates) and moves to the next; at `Done` it is a no-op.
//!   `Done` itself is never stored in `completed`.
//! * [`OnboardingState::skip`] jumps to `Done`, marks every content
//!   step (Welcome..=Shortcuts) completed, and sets `skipped`,
//!   mirroring web `skip()` -> `status: "skipped"`
//!   (`onboarding-store.ts:216-223`). Like web, skipping an already
//!   genuinely completed state is a no-op: it never downgrades
//!   `done` to `skipped` (`onboarding-store.ts:54-58`).
//! * `skip()` does **not** set `skip_on_startup`. On web those are
//!   separate systems: onboarding `status`/`skippedBy` lives in
//!   `onboarding-store.ts`, while "Skip on startup"
//!   (`WelcomeScreen.tsx:585-596`) is `skipWelcomeScreen` in the
//!   ui-store preferences. To reproduce "don't show again" the
//!   integrator sets both flags.
//! * [`OnboardingState::reset`] returns to [`OnboardingState::new`]
//!   progress (`Welcome`, nothing completed, not skipped) but
//!   **preserves `skip_on_startup`**, mirroring web `reset()`
//!   (`onboarding-store.ts:224`), which forgets onboarding progress
//!   without touching the ui-preferences flag. Call
//!   `set_skip_on_startup(false)` after `reset()` for a full reset.
//! * [`OnboardingState::should_show_on_startup`] is
//!   `!skip_on_startup && current != Done` (task formula). Web
//!   freezes the persisted skip value at startup and applies it
//!   from the next launch only (`WelcomeScreen.tsx:193-199,291-297`;
//!   `App.tsx:80-87,111-114`) — the integrator must snapshot this
//!   decision at launch the same way; toggling mid-session must not
//!   unmount the flow.
//! * [`OnboardingState::is_complete`] is `current == Done`, true
//!   after both genuine completion and `skip()`; use
//!   [`OnboardingState::is_skipped`] to tell them apart.
//!
//! # Integrator wiring (not done here)
//!
//! `settings.rs` does **not** have an onboarding field yet. Add:
//!
//! ```ignore
//! // in `Settings` (settings.rs), beside the other persisted prefs:
//! #[serde(default)]
//! pub onboarding_state: crate::onboarding::OnboardingState,
//! // and in `impl Default for Settings`:
//! onboarding_state: crate::onboarding::OnboardingState::new(),
//! ```
//!
//! (No `sanitize_all` entry is needed: the value is self-describing
//! serde data with per-field defaults, so old settings JSON without
//! the field loads as a fresh state.)
//!
//! `app.rs` then owns load/save and rendering:
//!
//! ```ignore
//! // startup (freeze once, like web App.tsx:85-87):
//! let show_onboarding = settings.onboarding_state.should_show_on_startup();
//! // per frame while shown, render the `current()` step; on
//! // next/skip: state.advance() / state.skip(), then
//! settings.onboarding_state = state.clone();
//! let _ = settings.save();
//! ```

use serde::{Deserialize, Serialize};

/// One step of the linear first-run flow, in display order.
///
/// Declaration order matches [`ONBOARDING_STEPS`]; `Done` is the
/// terminal step and is never recorded in
/// [`OnboardingState::completed`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum OnboardingStep {
    /// Landing step (web welcome home / PathBand choice).
    Welcome,
    /// Pick a project format (web format cards).
    Format,
    /// Browse templates (web templates sub-view).
    Templates,
    /// Keyboard shortcuts / keymap (web ProRow "Keys").
    Shortcuts,
    /// Terminal step: flow finished (genuinely or via skip).
    Done,
}

/// All onboarding steps in order: `Welcome` first, `Done` last.
pub const ONBOARDING_STEPS: &[OnboardingStep] = &[
    OnboardingStep::Welcome,
    OnboardingStep::Format,
    OnboardingStep::Templates,
    OnboardingStep::Shortcuts,
    OnboardingStep::Done,
];

impl OnboardingStep {
    /// Stable lowercase id (`"welcome"`, `"format"`, ...), mirroring
    /// the web `ViewMode`/sheet id style (`WelcomeScreen.tsx:175`).
    pub const fn id(self) -> &'static str {
        match self {
            OnboardingStep::Welcome => "welcome",
            OnboardingStep::Format => "format",
            OnboardingStep::Templates => "templates",
            OnboardingStep::Shortcuts => "shortcuts",
            OnboardingStep::Done => "done",
        }
    }

    /// Display label shown as the step heading.
    pub const fn label(self) -> &'static str {
        match self {
            OnboardingStep::Welcome => "Welcome",
            OnboardingStep::Format => "Format",
            OnboardingStep::Templates => "Templates",
            OnboardingStep::Shortcuts => "Shortcuts",
            OnboardingStep::Done => "Done",
        }
    }

    /// Zero-based position in [`ONBOARDING_STEPS`].
    pub const fn index(self) -> usize {
        match self {
            OnboardingStep::Welcome => 0,
            OnboardingStep::Format => 1,
            OnboardingStep::Templates => 2,
            OnboardingStep::Shortcuts => 3,
            OnboardingStep::Done => 4,
        }
    }

    /// Total number of steps ([`ONBOARDING_STEPS`] length, 5).
    pub const fn total() -> usize {
        ONBOARDING_STEPS.len()
    }

    /// The following step; `Done` (terminal) maps to itself.
    pub const fn next(self) -> Self {
        match self {
            OnboardingStep::Welcome => OnboardingStep::Format,
            OnboardingStep::Format => OnboardingStep::Templates,
            OnboardingStep::Templates => OnboardingStep::Shortcuts,
            OnboardingStep::Shortcuts => OnboardingStep::Done,
            OnboardingStep::Done => OnboardingStep::Done,
        }
    }
}

fn default_step() -> OnboardingStep {
    OnboardingStep::Welcome
}

/// Serializable onboarding progress value (see module docs for the
/// exact semantics). Persistence is owned by `settings.rs` later;
/// this type is only the value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OnboardingState {
    /// Step currently shown. Defaults to `Welcome` when absent from
    /// older JSON.
    #[serde(default = "default_step")]
    pub current: OnboardingStep,
    /// Steps finished via [`advance`](Self::advance) /
    /// [`skip`](Self::skip), in the order they were completed,
    /// without duplicates. `Done` is never stored here.
    #[serde(default)]
    pub completed: Vec<OnboardingStep>,
    /// "Skip on startup" preference: when `true`, onboarding is not
    /// shown at launch (applied from the next startup, like web).
    /// Independent of [`skipped`](Self::skipped).
    #[serde(default)]
    pub skip_on_startup: bool,
    /// `true` when the flow was ended via [`skip`](Self::skip)
    /// rather than by advancing through every step (web
    /// `status: "skipped"` vs `"done"`).
    #[serde(default)]
    pub skipped: bool,
}

impl Default for OnboardingState {
    fn default() -> Self {
        Self::new()
    }
}

impl OnboardingState {
    /// Fresh state: at `Welcome`, nothing completed, no skip
    /// preference, not skipped.
    pub fn new() -> Self {
        Self {
            current: OnboardingStep::Welcome,
            completed: Vec::new(),
            skip_on_startup: false,
            skipped: false,
        }
    }

    /// The step currently shown.
    pub fn current(&self) -> OnboardingStep {
        self.current
    }

    /// Zero-based index of the current step in [`ONBOARDING_STEPS`].
    pub fn index(&self) -> usize {
        self.current.index()
    }

    /// Total number of steps (5).
    pub fn total(&self) -> usize {
        OnboardingStep::total()
    }

    /// `"Step {n} of {total}"` with 1-based `n`, e.g. `"Step 2 of 5"`
    /// at `Format` and `"Step 5 of 5"` at `Done`.
    pub fn progress_label(&self) -> String {
        format!("Step {} of {}", self.current.index() + 1, self.total())
    }

    /// Whether `step` has been recorded as completed.
    pub fn is_completed(&self, step: OnboardingStep) -> bool {
        self.completed.contains(&step)
    }

    /// Whether the flow has reached `Done` (genuinely or by skip).
    pub fn is_complete(&self) -> bool {
        self.current == OnboardingStep::Done
    }

    /// Whether the flow was ended by [`skip`](Self::skip) instead of
    /// advancing through every step.
    pub fn is_skipped(&self) -> bool {
        self.skipped
    }

    /// Whether onboarding should be shown at launch:
    /// `!skip_on_startup && current != Done`. Snapshot this once at
    /// startup (see module docs); do not gate rendering on the live
    /// value mid-session.
    pub fn should_show_on_startup(&self) -> bool {
        !self.skip_on_startup && self.current != OnboardingStep::Done
    }

    /// Set the "skip on startup" preference. Applies from the next
    /// startup; does not move `current` and does not set
    /// [`skipped`](Self::skipped).
    pub fn set_skip_on_startup(&mut self, skip: bool) {
        self.skip_on_startup = skip;
    }

    /// Mark the current step completed and move to the next step.
    /// At `Done` this is a no-op (terminal step stays current and is
    /// never added to `completed`).
    pub fn advance(&mut self) {
        if self.current == OnboardingStep::Done {
            return;
        }
        if !self.completed.contains(&self.current) {
            self.completed.push(self.current);
        }
        self.current = self.current.next();
    }

    /// End the flow now: jump to `Done`, mark every content step
    /// (Welcome..=Shortcuts) completed, and set `skipped`.
    ///
    /// Does not touch `skip_on_startup` (separate preference, see
    /// module docs). No-op when already at `Done`: a genuinely
    /// completed flow is never downgraded to skipped, mirroring web
    /// `skip()` (`onboarding-store.ts:216-223`).
    pub fn skip(&mut self) {
        if self.current == OnboardingStep::Done {
            return;
        }
        self.completed = ONBOARDING_STEPS[..ONBOARDING_STEPS.len() - 1].to_vec();
        self.skipped = true;
        self.current = OnboardingStep::Done;
    }

    /// Forget progress: back to `Welcome` with nothing completed and
    /// not skipped. Preserves the `skip_on_startup` preference (web
    /// `reset()` does not touch the ui-preferences flag); call
    /// `set_skip_on_startup(false)` for a full reset.
    pub fn reset(&mut self) {
        let skip_on_startup = self.skip_on_startup;
        *self = Self::new();
        self.skip_on_startup = skip_on_startup;
    }
}

#[cfg(test)]
mod tests {
    use super::OnboardingStep::*;
    use super::*;

    #[test]
    fn new_state_is_at_welcome_and_shows_on_startup() {
        let state = OnboardingState::new();
        assert_eq!(state.current(), Welcome);
        assert!(state.completed.is_empty());
        assert!(!state.skip_on_startup);
        assert!(!state.skipped);
        assert!(!state.is_complete());
        assert!(!state.is_skipped());
        assert!(state.should_show_on_startup());
        assert_eq!(state.index(), 0);
        assert_eq!(state.total(), 5);
        assert_eq!(state.progress_label(), "Step 1 of 5");
        assert_eq!(OnboardingState::default(), state);
    }

    #[test]
    fn advance_walks_every_step_to_done_and_stays_there() {
        let mut state = OnboardingState::new();

        state.advance();
        assert_eq!(state.current(), Format);
        assert_eq!(state.completed, vec![Welcome]);
        assert_eq!(state.progress_label(), "Step 2 of 5");

        state.advance();
        assert_eq!(state.current(), Templates);
        assert_eq!(state.completed, vec![Welcome, Format]);
        assert_eq!(state.progress_label(), "Step 3 of 5");

        state.advance();
        assert_eq!(state.current(), Shortcuts);
        assert_eq!(state.completed, vec![Welcome, Format, Templates]);
        assert_eq!(state.progress_label(), "Step 4 of 5");
        assert!(!state.is_complete());
        assert!(state.should_show_on_startup());

        state.advance();
        assert_eq!(state.current(), Done);
        assert_eq!(state.completed, vec![Welcome, Format, Templates, Shortcuts]);
        assert_eq!(state.progress_label(), "Step 5 of 5");
        assert!(state.is_complete());
        assert!(!state.is_skipped());
        assert!(!state.should_show_on_startup());
        // Done is terminal: never recorded as completed.
        assert!(!state.is_completed(Done));

        // Extra advance() calls at Done are no-ops (no duplicates).
        state.advance();
        state.advance();
        assert_eq!(state.current(), Done);
        assert_eq!(state.completed, vec![Welcome, Format, Templates, Shortcuts]);
    }

    #[test]
    fn advance_does_not_duplicate_an_already_completed_step() {
        // Reachable after direct field assignment / foreign JSON.
        let mut state = OnboardingState::new();
        state.completed = vec![Welcome];
        state.advance();
        assert_eq!(state.completed, vec![Welcome]);
        assert_eq!(state.current(), Format);
    }

    #[test]
    fn skip_from_start_completes_all_content_steps() {
        let mut state = OnboardingState::new();
        state.skip();
        assert_eq!(state.current(), Done);
        assert_eq!(state.completed, vec![Welcome, Format, Templates, Shortcuts]);
        assert!(state.is_skipped());
        assert!(state.is_complete());
        assert!(!state.should_show_on_startup());
        // skip_on_startup is a separate preference: untouched.
        assert!(!state.skip_on_startup);

        // Idempotent.
        state.skip();
        assert_eq!(state.current(), Done);
        assert!(state.is_skipped());
        assert_eq!(state.completed, vec![Welcome, Format, Templates, Shortcuts]);
    }

    #[test]
    fn skip_mid_flow_jumps_to_done() {
        let mut state = OnboardingState::new();
        state.advance(); // Format, completed = [Welcome]
        state.skip();
        assert_eq!(state.current(), Done);
        assert_eq!(state.completed, vec![Welcome, Format, Templates, Shortcuts]);
        assert!(state.is_skipped());
    }

    #[test]
    fn skip_never_downgrades_genuine_completion() {
        // Web: skip() is a no-op on status when already done.
        let mut state = OnboardingState::new();
        for _ in 0..4 {
            state.advance();
        }
        assert!(state.is_complete());
        assert!(!state.is_skipped());
        state.skip();
        assert_eq!(state.current(), Done);
        assert!(!state.is_skipped());
        assert_eq!(state.completed, vec![Welcome, Format, Templates, Shortcuts]);
    }

    #[test]
    fn should_show_on_startup_matrix() {
        // (at Welcome, skip_on_startup=false) -> show
        let mut state = OnboardingState::new();
        assert!(state.should_show_on_startup());
        // (at Welcome, skip=true) -> hide, but stay at Welcome.
        state.set_skip_on_startup(true);
        assert!(!state.should_show_on_startup());
        assert_eq!(state.current(), Welcome);
        assert!(!state.is_skipped());
        // Toggling back re-shows (next-launch semantics are the
        // integrator's snapshot, not this value's).
        state.set_skip_on_startup(false);
        assert!(state.should_show_on_startup());
        // (mid-flow, skip=false) -> show (resume at current step).
        state.advance();
        assert!(state.should_show_on_startup());
        // (Done, skip=false) -> hide.
        state.skip();
        assert!(!state.should_show_on_startup());
        // (Done, skip=true) -> hide.
        state.set_skip_on_startup(true);
        assert!(!state.should_show_on_startup());
    }

    #[test]
    fn set_skip_on_startup_is_independent_of_progress() {
        let mut state = OnboardingState::new();
        state.set_skip_on_startup(true);
        state.advance();
        assert!(state.skip_on_startup);
        assert_eq!(state.current(), Format);
        assert!(!state.is_skipped());
        state.set_skip_on_startup(false);
        assert!(!state.skip_on_startup);
        assert_eq!(state.completed, vec![Welcome]);
    }

    #[test]
    fn reset_forgets_progress_but_preserves_skip_preference() {
        let mut state = OnboardingState::new();
        state.set_skip_on_startup(true);
        state.advance();
        state.skip();
        assert!(state.is_skipped());

        state.reset();
        assert_eq!(state.current(), Welcome);
        assert!(state.completed.is_empty());
        assert!(!state.is_skipped());
        assert!(!state.is_complete());
        assert!(state.skip_on_startup, "preference survives reset (web parity)");
        assert!(!state.should_show_on_startup());

        // Full reset = reset + clear the preference.
        state.set_skip_on_startup(false);
        assert!(state.should_show_on_startup());
        state.advance();
        state.reset();
        assert_eq!(state, OnboardingState::new());
    }

    #[test]
    fn progress_labels_cover_every_step() {
        let mut state = OnboardingState::new();
        let expected = [
            "Step 1 of 5",
            "Step 2 of 5",
            "Step 3 of 5",
            "Step 4 of 5",
            "Step 5 of 5",
        ];
        for (i, label) in expected.iter().enumerate() {
            assert_eq!(state.current().index(), i, "step {label}");
            assert_eq!(state.index(), i);
            assert_eq!(state.progress_label(), *label);
            state.advance();
        }
        assert_eq!(state.total(), 5);
    }

    #[test]
    fn step_ids_labels_index_and_next_match_the_step_list() {
        assert_eq!(
            ONBOARDING_STEPS,
            [Welcome, Format, Templates, Shortcuts, Done].as_slice()
        );
        let ids = ["welcome", "format", "templates", "shortcuts", "done"];
        let labels = ["Welcome", "Format", "Templates", "Shortcuts", "Done"];
        for (i, step) in ONBOARDING_STEPS.iter().enumerate() {
            assert_eq!(step.id(), ids[i]);
            assert_eq!(step.label(), labels[i]);
            assert_eq!(step.index(), i);
        }
        assert_eq!(OnboardingStep::total(), 5);
        assert_eq!(Welcome.next(), Format);
        assert_eq!(Format.next(), Templates);
        assert_eq!(Templates.next(), Shortcuts);
        assert_eq!(Shortcuts.next(), Done);
        assert_eq!(Done.next(), Done);
    }

    #[test]
    fn serde_roundtrip_preserves_mid_flow_and_skipped_states() {
        let mut mid = OnboardingState::new();
        mid.advance();
        mid.advance();
        mid.set_skip_on_startup(true);
        let json = serde_json::to_string(&mid).expect("serializes");
        assert!(json.contains("\"current\":\"Templates\""), "json: {json}");
        assert!(json.contains("\"skip_on_startup\":true"), "json: {json}");
        assert!(json.contains("\"skipped\":false"), "json: {json}");
        let back: OnboardingState = serde_json::from_str(&json).expect("parses back");
        assert_eq!(back, mid);

        let mut skipped_state = OnboardingState::new();
        skipped_state.skip();
        let json = serde_json::to_string(&skipped_state).expect("serializes");
        assert!(json.contains("\"current\":\"Done\""), "json: {json}");
        assert!(json.contains("\"skipped\":true"), "json: {json}");
        let back: OnboardingState = serde_json::from_str(&json).expect("parses back");
        assert_eq!(back, skipped_state);
        assert!(back.is_skipped());
    }

    #[test]
    fn serde_missing_fields_take_new_state_defaults() {
        // Seam for settings.rs: old JSON without the field, and {}
        // inside the field, both load as a fresh state.
        let empty: OnboardingState = serde_json::from_str("{}").expect("empty object parses");
        assert_eq!(empty, OnboardingState::new());

        let partial: OnboardingState =
            serde_json::from_str(r#"{"current":"Templates"}"#).expect("partial parses");
        assert_eq!(partial.current(), Templates);
        assert!(partial.completed.is_empty());
        assert!(!partial.skip_on_startup);
        assert!(!partial.skipped);
    }

    #[test]
    fn serde_rejects_unknown_step_names() {
        let err = serde_json::from_str::<OnboardingState>(r#"{"current":"Bogus"}"#);
        assert!(err.is_err(), "unknown variant must not silently load");
    }
}
