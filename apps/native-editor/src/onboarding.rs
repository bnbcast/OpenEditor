//! First-run onboarding state machine (T908): pure value, no egui.
//!
//! Persistence seam is serde — [`OnboardingState`] derives
//! `Serialize`/`Deserialize`; `settings.rs` embeds it as
//! `Settings::onboarding_state` since T1120 (missing from older
//! JSON -> [`OnboardingState::new`] via serde `default`).
//! Deserializing `completed` sanitizes it on the way in (drops
//! `Done`, dedupes; see the field docs), and the free helpers
//! [`state_to_json`] / [`state_from_json`] convert to/from JSON
//! strings (also sanitizing `completed`); [`save_state_to_path`] /
//! [`load_state_from_path`] delegate file I/O to
//! `crate::project_io` (inheriting its atomic save and rolling
//! `.bak` backup). The one remaining integrator wiring (a single
//! line in `Settings::sanitize_all`, for values assigned
//! programmatically rather than parsed) is shown below.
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
//! # Integrator wiring (T1120 done; one `sanitize_all` line left)
//!
//! `settings.rs` already has the field (T1120), beside the other
//! persisted prefs, with `OnboardingState::new()` in
//! `impl Default for Settings`:
//!
//! ```ignore
//! #[serde(default)]
//! pub onboarding_state: crate::onboarding::OnboardingState,
//! ```
//!
//! Old settings JSON without the field loads as a fresh state.
//! Deserializing `completed` drops `Done` and dedupes (via
//! `deserialize_with`), so a settings load through serde is already
//! sanitized even though `Settings::sanitize_all` currently leaves
//! `onboarding_state` untouched. To also cover a value assigned
//! programmatically (bypassing serde) and then passed through
//! `sanitize_all`, the settings integrator adds exactly this one
//! line in `Settings::sanitize_all` (`settings.rs`):
//!
//! ```ignore
//! self.onboarding_state = self.onboarding_state.sanitized();
//! ```
//!
//! Equivalently `sanitize_loaded_state(&self.onboarding_state)` —
//! see [`sanitize_loaded_state`]. Idempotent (see
//! [`OnboardingState::sanitized`]).
//!
//! `app.rs` owns load/save and rendering (T1120 froze the startup
//! gate in `blank()`); per frame while shown:
//!
//! ```ignore
//! // startup (freeze once, like web App.tsx:85-87):
//! let show_onboarding = settings.onboarding_state.should_show_on_startup();
//! // per frame while shown, render the `current()` step; on
//! // next/skip: state.advance() / state.skip(), then
//! settings.onboarding_state = state.clone();
//! let _ = settings.save();
//! ```

use std::path::Path;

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
/// exact semantics). File persistence goes through
/// [`save_state_to_path`] / [`load_state_from_path`] below (or
/// embedding in `settings.rs`, as `Settings::onboarding_state`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OnboardingState {
    /// Step currently shown. Defaults to `Welcome` when absent from
    /// older JSON.
    #[serde(default = "default_step")]
    pub current: OnboardingStep,
    /// Steps finished via [`advance`](Self::advance) /
    /// [`skip`](Self::skip), in the order they were completed,
    /// without duplicates. `Done` is never stored here:
    /// deserialization sanitizes the list on the way in (drops
    /// `Done`, dedupes keeping first-occurrence order — including
    /// on the `settings.rs` load path, not just the JSON helpers
    /// below). No other clamping: unknown step names are a serde
    /// error, and steps ahead of `current` are preserved as-is.
    #[serde(default, deserialize_with = "deserialize_completed")]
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

    /// Return this state with the `completed` invariants restored
    /// (the same rules as deserialization / the JSON helpers):
    /// drop `Done` and dedupe, keeping first-occurrence order. No
    /// other field is touched, and no other clamping is done
    /// (unknown step names cannot occur in a typed value; steps
    /// ahead of `current` are preserved). Idempotent: a valid
    /// state is returned unchanged, so a second call is a no-op.
    ///
    /// This covers values that bypassed serde (direct field
    /// assignment, a programmatically built `Settings`); callers
    /// that hold such a value can store `state.sanitized()`.
    pub fn sanitized(mut self) -> Self {
        sanitize_completed(&mut self);
        self
    }
}

// -- Wizard UI helpers (T1332) ---------------------------------------
//
// Free-function centralizations of the arithmetic / title lookups the
// `app.rs` wizard spells inline (the step heading via
// [`OnboardingStep::label`], Finish-vs-Next at the last content step).
// Only the real content steps are counted: `Done` is terminal (never
// recorded in `completed`) and excluded from [`step_count`].

/// Zero-based index of `step` in [`ONBOARDING_STEPS`] (delegates to
/// [`OnboardingStep::index`]): `Welcome` 0 .. `Shortcuts` 3, and the
/// terminal `Done` 4 — i.e. [`step_count`] (one past the last real
/// step), since `Done` is excluded from the real-step count.
pub const fn step_index(step: OnboardingStep) -> usize {
    step.index()
}

/// Number of real content steps, excluding the terminal `Done`:
/// `Welcome..=Shortcuts` (4) — [`ONBOARDING_STEPS`] length minus the
/// trailing `Done`, the same slicing as [`OnboardingState::skip`].
pub const fn step_count() -> usize {
    ONBOARDING_STEPS.len() - 1
}

/// Wizard progress as a fraction in `0.0..=1.0`: distinct real
/// content steps recorded in `completed` divided by [`step_count`].
/// A `Done` state is `1.0` regardless of `completed`. Counting only
/// the canonical real steps (rather than `completed.len()`) means
/// duplicate or `Done` entries in a programmatically assigned,
/// unsanitized `completed` cannot inflate the fraction; the result
/// is clamped to `0.0..=1.0` regardless.
pub fn progress_fraction(state: &OnboardingState) -> f32 {
    if state.current() == OnboardingStep::Done {
        return 1.0;
    }
    let total = step_count();
    if total == 0 {
        return 0.0;
    }
    let completed_real = ONBOARDING_STEPS[..total]
        .iter()
        .filter(|&step| state.completed.contains(&step))
        .count();
    (completed_real as f32 / total as f32).clamp(0.0, 1.0)
}

/// Title of the step following `step` ([`OnboardingStep::next`]),
/// reusing the canonical [`OnboardingStep::label`] strings already in
/// this file (no new copy): `Welcome` -> `"Format"`, `Format` ->
/// `"Templates"`, `Templates` -> `"Shortcuts"`, `Shortcuts` ->
/// `"Done"`. At the terminal `Done`, `next()` maps to itself, so
/// this also returns `"Done"`.
pub const fn next_step_title(step: OnboardingStep) -> &'static str {
    step.next().label()
}

/// Whether `step` is the last real content step (`Shortcuts`): the
/// step whose advance finishes the flow, where a wizard shows
/// Finish instead of Next. `Done` is terminal and excluded from the
/// real steps, so it (and every earlier step) is not the last step.
pub const fn is_last_step(step: OnboardingStep) -> bool {
    step_index(step) + 1 == step_count()
}

/// The `completed` sanitizing rules (T908 semantics, unchanged):
/// drop `Done` (never recorded as completed) and dedupe, keeping
/// first-occurrence order. Nothing else is clamped or reordered.
fn sanitized_completed(completed: Vec<OnboardingStep>) -> Vec<OnboardingStep> {
    let mut sanitized: Vec<OnboardingStep> = Vec::new();
    for step in completed {
        if step != OnboardingStep::Done && !sanitized.contains(&step) {
            sanitized.push(step);
        }
    }
    sanitized
}

/// Restore the `completed` invariants in place (see
/// [`sanitized_completed`]).
fn sanitize_completed(state: &mut OnboardingState) {
    state.completed = sanitized_completed(std::mem::take(&mut state.completed));
}

/// `serde(deserialize_with)` for [`OnboardingState::completed`]:
/// parse the list, then apply [`sanitized_completed`], so *every*
/// deserialization path — including `settings.rs` embedding the
/// state and loading it via serde — sanitizes `completed`, not
/// only [`state_from_json`] / [`load_state_from_path`]. Wire shape
/// is unchanged (serialization still emits the plain list);
/// unknown step names remain a serde error.
fn deserialize_completed<'de, D>(deserializer: D) -> Result<Vec<OnboardingStep>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let completed = Vec::<OnboardingStep>::deserialize(deserializer)?;
    Ok(sanitized_completed(completed))
}

/// Sanitize a loaded state's `completed` without mutating the
/// input (a clone via [`OnboardingState::sanitized`]).
///
/// For the settings integrator: `Settings::sanitize_all` can call
/// `self.onboarding_state = self.onboarding_state.sanitized();`
/// (equivalently
/// `self.onboarding_state = sanitize_loaded_state(&self.onboarding_state);`)
/// to also cover values assigned programmatically. Idempotent; a
/// valid state is returned unchanged.
pub fn sanitize_loaded_state(state: &OnboardingState) -> OnboardingState {
    state.clone().sanitized()
}

/// Serialize `state` as pretty-printed JSON.
///
/// Infallible in practice — [`OnboardingState`] is plain enums,
/// bools, and a `Vec` of enums with derived `Serialize` — so a
/// serialization error (which cannot happen for these types) is
/// treated as a programming error via `expect`.
pub fn state_to_json(state: &OnboardingState) -> String {
    serde_json::to_string_pretty(state).expect("OnboardingState serializes")
}

/// Parse `state` from a JSON string, sanitizing `completed`
/// (deduped, `Done` removed; see `sanitize_completed`).
///
/// Missing fields take the per-field serde defaults, so `"{}"`
/// loads as [`OnboardingState::new`] and partial JSON (e.g. older
/// settings files) loads with the absent fields defaulted. An
/// unknown step name (in `current` or `completed`) is an `Err` —
/// serde's enum decoding rejects unknown variants rather than
/// silently defaulting — as is malformed JSON or a wrongly-typed
/// field.
pub fn state_from_json(json: &str) -> Result<OnboardingState, String> {
    let state: OnboardingState =
        serde_json::from_str(json).map_err(|err| err.to_string())?;
    // `completed` is already sanitized by `deserialize_with`; the
    // explicit `sanitized()` keeps this helper self-contained and
    // is idempotent.
    Ok(state.sanitized())
}

/// Save `state` as JSON to `path`.
///
/// Delegates to `crate::project_io::save_project(path, &value)`
/// (with `value` from `serde_json::to_value(state)`), inheriting
/// that save's atomicity and rolling backup exactly: serialize
/// first, write + flush + `sync_all` a uniquely named temp sibling
/// in the destination directory, copy any existing non-empty target
/// to `<path>.bak`, then rename over `path` (including the Windows
/// rename-replace fallback); missing parent directories are
/// created, and a failed save leaves any previous file intact.
///
/// # Errors
///
/// Returns `Err(String)` (the mapped `Display` of the underlying
/// serialization / `crate::project_io::ProjectIoError`) on any
/// serialization or filesystem failure.
pub fn save_state_to_path(path: &Path, state: &OnboardingState) -> Result<(), String> {
    let value = serde_json::to_value(state).map_err(|err| err.to_string())?;
    crate::project_io::save_project(path, &value).map_err(|err| err.to_string())
}

/// Load onboarding state from the JSON file at `path`, sanitizing
/// `completed` exactly as [`state_from_json`] does.
///
/// Delegates reading/parsing to `crate::project_io::load_project`
/// (the raw `Value` loader — capped read, version-agnostic) and
/// extracts the state from the returned
/// `ProjectModel.value` via `serde_json::from_value`.
///
/// # Errors
///
/// Returns `Err(String)` (the mapped `Display` of the underlying
/// `crate::project_io::ProjectIoError` / serde error) when the
/// file is missing/unreadable, is not valid JSON, has wrongly-typed
/// fields, or names an unknown step.
pub fn load_state_from_path(path: &Path) -> Result<OnboardingState, String> {
    let model = crate::project_io::load_project(path).map_err(|err| err.to_string())?;
    let state: OnboardingState =
        serde_json::from_value(model.value).map_err(|err| err.to_string())?;
    // As in `state_from_json`: idempotently re-apply the rules (see
    // `OnboardingState::sanitized`).
    Ok(state.sanitized())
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

    /// Unique empty directory under the OS temp dir for one test
    /// (same pattern as `project_io`'s tests; no `tempfile` dep).
    fn temp_test_dir(tag: &str) -> std::path::PathBuf {
        let unique = format!(
            "openreel-native-editor-onboarding-{tag}-test-{}-{}",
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

    #[test]
    fn state_json_roundtrips_progressed_state_with_both_skip_flags() {
        // Advance x2 + "skip on startup" preference.
        let mut state = OnboardingState::new();
        state.advance();
        state.advance();
        state.set_skip_on_startup(true);
        assert_eq!(state.current(), Templates);
        assert_eq!(state.completed, vec![Welcome, Format]);

        let json = state_to_json(&state);
        // Pretty-printed: indented, colon followed by a space.
        assert!(json.contains('\n'), "pretty JSON expected: {json}");
        assert!(
            json.contains("\"current\": \"Templates\""),
            "json: {json}"
        );
        assert_eq!(state_from_json(&json).expect("round-trips"), state);

        // Advance x2 + skip() ("skipped" flag, flow ended at Done).
        let mut skipped = OnboardingState::new();
        skipped.advance();
        skipped.advance();
        skipped.skip();
        assert_eq!(skipped.current(), Done);
        assert!(skipped.is_skipped());
        let json = state_to_json(&skipped);
        assert!(json.contains("\"skipped\": true"), "json: {json}");
        assert_eq!(state_from_json(&json).expect("round-trips"), skipped);
    }

    #[test]
    fn state_from_json_defaults_partial_and_rejects_invalid() {
        // Partial JSON: {} loads as a fresh state, absent fields
        // in a partial object take the serde defaults.
        assert_eq!(
            state_from_json("{}").expect("empty parses"),
            OnboardingState::new()
        );
        let partial = state_from_json(r#"{"current":"Templates"}"#).expect("partial parses");
        assert_eq!(partial.current(), Templates);
        assert!(partial.completed.is_empty());
        assert!(!partial.skip_on_startup);
        assert!(!partial.skipped);

        // Invalid step string: serde's enum decoding rejects
        // unknown variants (in either field) rather than defaulting.
        assert!(state_from_json(r#"{"current":"Bogus"}"#).is_err());
        assert!(state_from_json(r#"{"completed":["Bogus"]}"#).is_err());
        // Malformed JSON and wrongly-typed fields are Err too.
        assert!(state_from_json("not json").is_err());
        assert!(state_from_json(r#"{"skip_on_startup":"yes"}"#).is_err());
    }

    #[test]
    fn state_from_json_sanitizes_completed_dedupes_and_drops_done() {
        let loaded = state_from_json(
            r#"{"current":"Format","completed":["Welcome","Welcome","Done"]}"#,
        )
        .expect("parses");
        assert_eq!(loaded.current(), Format);
        assert_eq!(loaded.completed, vec![Welcome]);

        // First-occurrence order is preserved for the survivors.
        let loaded = state_from_json(
            r#"{"completed":["Shortcuts","Welcome","Shortcuts","Done","Format","Welcome"]}"#,
        )
        .expect("parses");
        assert_eq!(loaded.completed, vec![Shortcuts, Welcome, Format]);
    }

    #[test]
    fn t1226_state_from_json_invalid_completed_sanitized_without_clamping() {
        // Only `Done` entries: dropped, leaving an empty list. Other
        // fields are untouched.
        let loaded = state_from_json(
            r#"{"current":"Welcome","completed":["Done","Done"],"skip_on_startup":true}"#,
        )
        .expect("parses");
        assert!(loaded.completed.is_empty());
        assert!(loaded.skip_on_startup);

        // Existing rules only: drop `Done` + dedupe (first
        // occurrence). No clamping to `current` and no reordering:
        // a "future" step (Shortcuts while still at Welcome) is
        // preserved in place.
        let loaded = state_from_json(
            r#"{"current":"Welcome","completed":["Shortcuts","Done","Welcome","Shortcuts"]}"#,
        )
        .expect("parses");
        assert_eq!(loaded.current(), Welcome);
        assert_eq!(loaded.completed, vec![Shortcuts, Welcome]);

        // Unknown step ids are not sanitized away: serde rejects
        // them (in `completed` as in `current`).
        assert!(state_from_json(r#"{"completed":["Bogus"]}"#).is_err());
        assert!(state_from_json(r#"{"completed":["Welcome","Bogus"]}"#).is_err());
    }

    #[test]
    fn t1226_direct_deserialization_sanitizes_completed_settings_path() {
        // T1120 caveat: `settings.rs` embeds the state and reaches
        // it via serde's derived `Deserialize` (not via
        // `state_from_json`), and `sanitize_all` leaves it
        // untouched — so the derive itself must sanitize.
        let loaded: OnboardingState = serde_json::from_str(
            r#"{"current":"Templates","completed":["Welcome","Done","Welcome","Format"],"skip_on_startup":true}"#,
        )
        .expect("parses");
        assert_eq!(loaded.current(), Templates);
        assert_eq!(loaded.completed, vec![Welcome, Format]);
        assert!(loaded.skip_on_startup);
        assert!(!loaded.skipped);

        // Absent `completed` still defaults to empty.
        let loaded: OnboardingState =
            serde_json::from_str(r#"{"current":"Format"}"#).expect("parses");
        assert!(loaded.completed.is_empty());
    }

    #[test]
    fn t1226_sanitized_method_is_idempotent_and_leaves_valid_unchanged() {
        let dirty = OnboardingState {
            current: Templates,
            completed: vec![Welcome, Done, Welcome, Format, Done],
            skip_on_startup: true,
            skipped: false,
        };
        let once = dirty.sanitized();
        assert_eq!(once.completed, vec![Welcome, Format]);
        // Only `completed` changed.
        assert_eq!(once.current(), Templates);
        assert!(once.skip_on_startup);
        assert!(!once.skipped);
        // Idempotent.
        assert_eq!(once.clone().sanitized(), once);
        assert_eq!(once.clone().sanitized().sanitized(), once);

        // A valid (mid-flow) state is returned unchanged.
        let mut valid = OnboardingState::new();
        valid.advance();
        valid.advance();
        valid.set_skip_on_startup(true);
        assert_eq!(valid.clone().sanitized(), valid);

        // Fresh and genuinely-completed/skipped states too.
        assert_eq!(OnboardingState::new().sanitized(), OnboardingState::new());
        let mut skipped = OnboardingState::new();
        skipped.skip();
        assert_eq!(skipped.clone().sanitized(), skipped);
    }

    #[test]
    fn t1226_sanitize_loaded_state_sanitizes_a_copy() {
        let dirty = OnboardingState {
            current: Format,
            completed: vec![Welcome, Welcome, Done],
            skip_on_startup: false,
            skipped: false,
        };
        let cleaned = sanitize_loaded_state(&dirty);
        assert_eq!(cleaned.completed, vec![Welcome]);
        assert_eq!(cleaned.current(), Format);
        // The input is not mutated (shared-reference API).
        assert_eq!(dirty.completed, vec![Welcome, Welcome, Done]);

        // Valid state passes through unchanged.
        let mut valid = OnboardingState::new();
        valid.advance();
        assert_eq!(sanitize_loaded_state(&valid), valid);
    }

    #[test]
    fn t1332_step_index_count_last_step_and_next_step_title() {
        // Real steps exclude the terminal Done.
        assert_eq!(step_count(), 4);
        assert_eq!(OnboardingStep::total(), ONBOARDING_STEPS.len());
        assert_eq!(step_index(Welcome), 0);
        assert_eq!(step_index(Format), 1);
        assert_eq!(step_index(Templates), 2);
        assert_eq!(step_index(Shortcuts), 3);
        // Done sits one past the last real step (== step_count()).
        assert_eq!(step_index(Done), step_count());

        // Only the last content step is last; Done is terminal.
        assert!(!is_last_step(Welcome));
        assert!(!is_last_step(Format));
        assert!(!is_last_step(Templates));
        assert!(is_last_step(Shortcuts));
        assert!(!is_last_step(Done));

        // Next-step titles reuse the canonical `label()` strings.
        assert_eq!(next_step_title(Welcome), "Format");
        assert_eq!(next_step_title(Format), "Templates");
        assert_eq!(next_step_title(Templates), "Shortcuts");
        assert_eq!(next_step_title(Shortcuts), "Done");
        // Terminal: `next()` maps Done to itself.
        assert_eq!(next_step_title(Done), "Done");
        for step in ONBOARDING_STEPS.iter() {
            assert_eq!(next_step_title(*step), step.next().label());
        }
    }

    #[test]
    fn t1332_progress_fraction_empty_half_and_done() {
        // Empty progress.
        let mut state = OnboardingState::new();
        assert_eq!(progress_fraction(&state), 0.0);

        state.advance();
        assert_eq!(progress_fraction(&state), 0.25);

        // Half: 2 of the 4 real steps completed.
        state.advance();
        assert_eq!(state.completed, vec![Welcome, Format]);
        assert_eq!(progress_fraction(&state), 0.5);

        state.advance();
        assert_eq!(progress_fraction(&state), 0.75);

        // Genuinely reaching Done (all real steps completed).
        state.advance();
        assert_eq!(state.current(), Done);
        assert!(state.is_complete());
        assert_eq!(progress_fraction(&state), 1.0);

        // Skipping to Done is also full progress.
        let mut skipped = OnboardingState::new();
        skipped.skip();
        assert_eq!(progress_fraction(&skipped), 1.0);

        // A Done state is 1.0 even if `completed` is empty (e.g.
        // loaded JSON pinning `current` to Done).
        let done_bare =
            state_from_json(r#"{"current":"Done","completed":[]}"#).expect("parses");
        assert_eq!(done_bare.current(), Done);
        assert!(done_bare.completed.is_empty());
        assert_eq!(progress_fraction(&done_bare), 1.0);
    }

    #[test]
    fn t1332_progress_fraction_duplicates_sanitized_via_json() {
        // T1226 sanitized path: duplicates (and Done) are dropped on
        // load, so the fraction counts each real step once.
        let loaded = state_from_json(
            r#"{"current":"Templates","completed":["Welcome","Welcome","Format","Done","Format"]}"#,
        )
        .expect("parses");
        assert_eq!(loaded.completed, vec![Welcome, Format]);
        assert_eq!(progress_fraction(&loaded), 0.5);

        // Only Done entries sanitize away to no progress.
        let loaded =
            state_from_json(r#"{"current":"Welcome","completed":["Done","Done"]}"#)
                .expect("parses");
        assert!(loaded.completed.is_empty());
        assert_eq!(progress_fraction(&loaded), 0.0);

        // Even a programmatically assigned unsanitized `completed`
        // (direct struct literal, bypassing serde) cannot inflate
        // or overflow the fraction: distinct real steps only,
        // clamped to 1.0.
        let dirty = OnboardingState {
            current: Templates,
            completed: vec![Welcome, Welcome, Format, Format, Done],
            skip_on_startup: false,
            skipped: false,
        };
        assert_eq!(progress_fraction(&dirty), 0.5);

        let overfull = OnboardingState {
            current: Templates,
            completed: vec![
                Welcome, Format, Templates, Shortcuts, Welcome, Format, Templates, Shortcuts,
            ],
            skip_on_startup: false,
            skipped: false,
        };
        assert_eq!(progress_fraction(&overfull), 1.0);
    }

    #[test]
    fn save_and_load_state_roundtrip_via_project_io_in_tempdir() {
        let dir = temp_test_dir("t1010-roundtrip");
        // Nested path: save_project creates missing parents.
        let path = dir.join("nested").join("onboarding.json");

        let mut state = OnboardingState::new();
        state.advance();
        state.advance();
        state.set_skip_on_startup(true);
        save_state_to_path(&path, &state).expect("saves");
        assert!(path.exists());

        let loaded = load_state_from_path(&path).expect("loads back");
        assert_eq!(loaded, state);

        // Overwriting save: new content loads back, and the
        // previous save is left in the rolling `.bak` that
        // `project_io::save_project` writes before the rename.
        let mut next = OnboardingState::new();
        next.skip();
        save_state_to_path(&path, &next).expect("overwrites");
        assert_eq!(load_state_from_path(&path).expect("reloads"), next);
        assert!(
            crate::project_io::backup_path_for(&path).exists(),
            "overwriting save must leave the inherited rolling .bak"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_state_from_path_sanitizes_completed_and_missing_file_is_err() {
        let dir = temp_test_dir("t1010-load-sanitize");
        let path = dir.join("onboarding.json");
        std::fs::write(
            &path,
            r#"{"completed":["Welcome","Welcome","Done"]}"#,
        )
        .expect("seed raw state file");

        let loaded = load_state_from_path(&path).expect("loads");
        assert_eq!(loaded.completed, vec![Welcome]);
        assert_eq!(loaded.current(), Welcome);

        let missing = dir.join("missing.json");
        assert!(load_state_from_path(&missing).is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
