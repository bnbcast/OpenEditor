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
//! # Personas / PathBand tiles (T1846 data layer; wizard UI follow-up)
//!
//! Web **does** define personas, so this catalog mirrors them
//! verbatim rather than inventing native labels:
//! `OnboardingPersona = "pro" | "ai" | "learn" | "agent"`
//! (`apps/web/src/stores/onboarding-store.ts:17`, canonical
//! `PERSONAS` list at `:75`; persisted `persona?` at `:26`,
//! sanitized by `pick(r.persona, PERSONAS)` at `:106-107` —
//! unknown values dropped). [`ONBOARDING_PERSONAS`] lists them in
//! web PathBand tile order (`PathBand.tsx:29-48`): `ai`
//! ("Edit with AI"), `learn` ("Learn to edit"), `pro`
//! ("I already edit"), with tile titles/bodies copied verbatim.
//! The fourth entry, `agent`, is **not** a PathBand tile on web:
//! it is the band footer's "Connect an agent" entry
//! (`PathBand.tsx:211-221`, prompt "Using Claude Code, Cursor or
//! another agent?"); it is included here because it is a web
//! `PERSONAS` member. There are no native-invented
//! creator/educator/business/social personas.
//!
//! [`OnboardingState::persona`] persists the chosen id as
//! `Option<String>` (`#[serde(default)]`, so pre-T1846 JSON loads
//! as `None` — additive/backward compatible incl. the
//! `settings.rs` embedding). Only catalog ids (exact, lowercase;
//! surrounding whitespace trimmed) survive: deserialization,
//! [`state_from_json`], [`load_state_from_path`] and
//! [`OnboardingState::sanitized`] all map an unknown id to `None`
//! (never a serde error — unlike unknown step names).
//! [`OnboardingState::set_persona`] returns `true` and stores the
//! canonical id for a known id; for an unknown/empty id it clears
//! `persona` to `None` and returns `false`. `reset()` clears it
//! (via `new()`, mirroring web `reset()` at
//! `onboarding-store.ts:224` forgetting persona).
//! [`persona_catalog`] aliases [`ONBOARDING_PERSONAS`];
//! [`persona_by_id`] looks an entry up.
//!
//! Wizard UI follow-up (not in T1846): render one tile per
//! [`ONBOARDING_PERSONAS`] entry on the native `Welcome` step
//! (the `app.rs` wizard), calling `set_persona(id)` on pick —
//! the native analogue of web PathBand tile `select()` ->
//! `setPersona(id)` (`PathBand.tsx:124-133`). Converting a persona
//! into web `path` routing (`path?: "ai" | "learn"`,
//! `onboarding-store.ts:18`) is out of scope here; this task is
//! data layer only, no UI.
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
//! **Integrator must-fix (T1846):** adding `persona` breaks the
//! exhaustive `OnboardingState { ... }` literal in the
//! `settings.rs` tests again (fixed for `seen_coach_marks` by
//! T1721): add `persona: None,` after
//! `seen_coach_marks: Vec::new(),` in that literal. T1846 is
//! confined to this file and does not edit `settings.rs`.
//!
//! # Coach marks (T1680 data layer; T1746 overlay rendering)
//!
//! [`COACH_MARKS`] is a pure catalog of first-run lessons (media
//! pool, timeline, preview, inspector, export, Graphics,
//! Essential Sound, Beat sync). Each
//! [`CoachMark::target`] is a real native UI label/string verified
//! in `app.rs` (plus the owning module where `app.rs` only hosts
//! the panel): `"Timeline"` heading (`editor_ui`'s
//! `TopBottomPanel::bottom("timeline_panel")` in `app.rs`),
//! `"Export"` window title (`export_window` in `app.rs`) and
//! `"Export MP4..."` File-menu item (`menu_bar` in `app.rs`),
//! `"Templates"` (`WINDOW_TOGGLE_DEFS` menu entry and
//! `templates_window`'s window title in `app.rs`),
//! `"Keyboard Shortcuts"` (Help-menu item in `menu_bar` in
//! `app.rs`), `"Media Pool"` heading (`MediaPool::show_panel`
//! in `media_pool.rs`; panel id `"media_pool_panel"` in
//! `editor_ui`) and `"Inspector"` heading (`render_inspector`
//! in `inspector.rs`; panel id `"inspector_panel"` from
//! `render_inspector_panel`), `"Graphics"` (`WINDOW_TOGGLE_DEFS`
//! View/Window entry and `graphic_instances_window`'s window
//! title in `app.rs`; window id `"openeditor.graphics"`), and
//! `"Essential Sound"` collapsing header
//! (`render_essential_sound_section` in `inspector.rs`, inside
//! the same Inspector panel), and `"Beat sync"` section label
//! (`render_beat_sync_section` in `app.rs`, inside the
//! `"Markers"` window; window id `"openeditor.markers"`). The
//! preview pane has **no heading** in `app.rs` (the
//! `CentralPanel` in `editor_ui`),
//! so its lesson anchors on the transport `"Play"` button
//! (`PreviewPane::ui`'s transport bar in `preview.rs`) instead
//! of an invented "Program monitor" label.
//! [`coach_marks_for_step`] maps each
//! wizard step to its marks (every real step has at least one;
//! terminal `Done` has none); [`coach_mark_by_id`] looks a mark up
//! by id. Seen ids persist on [`OnboardingState::seen_coach_marks`]
//! (`#[serde(default)]`, so JSON written before this field loads
//! with an empty list — additive and backward compatible, incl.
//! through the `settings.rs` embedding; note the exhaustive
//! `OnboardingState { ... }` literal in `settings.rs` tests needs
//! the new field from its owner). `reset()` also clears seen
//! marks (it rebuilds via `new()`); [`OnboardingState::reset_coach_marks`]
//! clears only the marks. Unknown non-empty ids are recorded as
//! seen (forward compatibility if the catalog changes).
//!
//! Overlay rendering (T1746, lib-side; app mount is a follow-up):
//! [`show_coach_mark`] / [`render_coach_mark_overlay`] render one
//! mark as a foreground tooltip window positioned by
//! [`coach_tooltip_rect`] (below the anchor, flipped above on
//! overflow, clamped inside the screen with an 8px margin) and
//! return a [`CoachOverlayAction`] for the caller to apply
//! (`mark_seen`, advance/end the tour). The caller resolves
//! [`CoachMark::target`] to an anchor `Rect` (or `None` to centre
//! on screen); resolving label -> `Rect` and mounting per-frame in
//! `app.rs` remain integrator follow-ups. Rendering itself does
//! not mutate [`OnboardingState`].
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

// -- Personas (T1846): pure data layer, no UI ------------------------
//
// Web parity is verbatim: the ids are web's `OnboardingPersona`
// union (`onboarding-store.ts:17`, `PERSONAS` at `:75`) and the
// first three labels/blurbs are the PathBand tile copy
// (`PathBand.tsx:29-48`); `agent` copy is the band footer's
// connect-an-agent entry (`PathBand.tsx:211-221`). No generic
// creator/educator/business/social labels are invented here —
// web evidence exists, so the catalog mirrors it exactly. Wizard
// tiles rendering this catalog are a follow-up (see module docs).

/// One onboarding persona / PathBand-tile choice (pure data; the
/// wizard tiles rendering it are a follow-up — see module docs).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct OnboardingPersona {
    /// Stable persona id, exactly as in web's `OnboardingPersona`
    /// union (`"ai"`, `"learn"`, `"pro"`, `"agent"`); persisted on
    /// [`OnboardingState::persona`].
    pub id: &'static str,
    /// Tile heading, copied from web PathBand ("Edit with AI",
    /// ...; for `agent`, the footer link text "Connect an agent").
    pub label: &'static str,
    /// One-sentence tile body, copied from web PathBand.
    pub blurb: &'static str,
}

/// All onboarding personas, in web PathBand tile order (`ai`,
/// `learn`, `pro`) followed by `agent` (the band footer entry,
/// not a tile); ids are exactly web's `PERSONAS`
/// (`onboarding-store.ts:75`).
pub const ONBOARDING_PERSONAS: &[OnboardingPersona] = &[
    OnboardingPersona {
        id: "ai",
        label: "Edit with AI",
        blurb: "Describe the video you want. The AI cuts, trims and titles. Undo any step.",
    },
    OnboardingPersona {
        id: "learn",
        label: "Learn to edit",
        blurb: "Six short, hands-on lessons on a real project. About 10 minutes.",
    },
    OnboardingPersona {
        id: "pro",
        label: "I already edit",
        blurb: "Premiere, Resolve or Final Cut? Keys, import, your layout.",
    },
    OnboardingPersona {
        id: "agent",
        label: "Connect an agent",
        blurb: "Using Claude Code, Cursor or another agent?",
    },
];

/// The persona catalog: alias for [`ONBOARDING_PERSONAS`] (the
/// one place wizard code should read it from).
pub fn persona_catalog() -> &'static [OnboardingPersona] {
    ONBOARDING_PERSONAS
}

/// Look a persona up by id in [`ONBOARDING_PERSONAS`]; the id is
/// trimmed, and unknown (incl. empty) ids return `None`. Ids are
/// case-sensitive (web ids are lowercase).
pub fn persona_by_id(id: &str) -> Option<&'static OnboardingPersona> {
    let id = id.trim();
    ONBOARDING_PERSONAS.iter().find(|persona| persona.id == id)
}

/// `persona` sanitizing rules: trim, then keep only catalog ids
/// (stored in canonical form); unknown / empty ids become `None`.
fn sanitize_persona(persona: Option<String>) -> Option<String> {
    persona.and_then(|id| persona_by_id(&id).map(|persona| persona.id.to_string()))
}

/// `serde(deserialize_with)` for [`OnboardingState::persona`]:
/// parse, then apply [`sanitize_persona`], so every
/// deserialization path (including the `settings.rs` embedding)
/// drops unknown ids to `None` instead of erroring (web
/// `pick(r.persona, PERSONAS)` parity). Wire shape unchanged
/// (`"ai"` / `null`).
fn deserialize_persona<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let persona = Option::<String>::deserialize(deserializer)?;
    Ok(sanitize_persona(persona))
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
    /// Coach-mark ids already shown (see [`COACH_MARKS`]), in
    /// first-shown order, without duplicates. `#[serde(default)]`
    /// keeps pre-coach-mark JSON loading as an empty list
    /// (additive/backward compatible, incl. the `settings.rs`
    /// embedding). Deserialization trims each id, drops empty /
    /// whitespace-only entries, and dedupes (first occurrence).
    /// Non-catalog ids are kept (see [`mark_seen`](Self::mark_seen)).
    #[serde(default, deserialize_with = "deserialize_seen_coach_marks")]
    pub seen_coach_marks: Vec<String>,
    /// Chosen persona id (see [`ONBOARDING_PERSONAS`]), e.g. `"ai"`.
    /// `#[serde(default)]` keeps pre-persona JSON loading as
    /// `None` (additive/backward compatible, incl. the
    /// `settings.rs` embedding). Deserialization trims the id and
    /// maps unknown / empty ids to `None` (catalog validation);
    /// [`sanitized`](Self::sanitized) applies the same rule to
    /// programmatically assigned values. Use
    /// [`set_persona`](Self::set_persona) to set it.
    #[serde(default, deserialize_with = "deserialize_persona")]
    pub persona: Option<String>,
}

impl Default for OnboardingState {
    fn default() -> Self {
        Self::new()
    }
}

impl OnboardingState {
    /// Fresh state: at `Welcome`, nothing completed, no skip
    /// preference, not skipped, no persona chosen.
    pub fn new() -> Self {
        Self {
            current: OnboardingStep::Welcome,
            completed: Vec::new(),
            skip_on_startup: false,
            skipped: false,
            seen_coach_marks: Vec::new(),
            persona: None,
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

    /// Choose a persona by catalog id (see [`persona_by_id`]):
    /// the id is trimmed and, if known, stored in canonical form
    /// and `true` returned. An unknown, empty or whitespace-only
    /// id clears `persona` to `None` and returns `false` (a
    /// non-catalog id is never stored, and `current` is never
    /// moved). Direct field assignment bypasses this check;
    /// [`sanitized`](Self::sanitized) re-validates it.
    pub fn set_persona(&mut self, id: &str) -> bool {
        match persona_by_id(id) {
            Some(persona) => {
                self.persona = Some(persona.id.to_string());
                true
            }
            None => {
                self.persona = None;
                false
            }
        }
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

    /// Record coach mark `id` as seen (deduped). The id is trimmed;
    /// empty / whitespace-only ids are ignored. Any other non-empty
    /// id is recorded — including ids not in [`COACH_MARKS`] — so a
    /// future/renamed catalog entry stays "seen" across versions.
    pub fn mark_seen(&mut self, id: &str) {
        mark_seen_in(&mut self.seen_coach_marks, id);
    }

    /// Whether coach mark `id` (trimmed) has been recorded seen.
    /// Empty / whitespace-only ids are never seen.
    pub fn has_seen(&self, id: &str) -> bool {
        has_seen_in(&self.seen_coach_marks, id)
    }

    /// Forget every seen coach mark (they will show again). Wizard
    /// progress and preferences are untouched.
    pub fn reset_coach_marks(&mut self) {
        self.seen_coach_marks.clear();
    }

    /// Forget progress: back to `Welcome` with nothing completed and
    /// not skipped. Preserves the `skip_on_startup` preference (web
    /// `reset()` does not touch the ui-preferences flag); call
    /// `set_skip_on_startup(false)` for a full reset. Also clears
    /// seen coach marks and `persona` (rebuilt via
    /// [`new`](Self::new); web `reset()` likewise forgets persona,
    /// `onboarding-store.ts:224`).
    pub fn reset(&mut self) {
        let skip_on_startup = self.skip_on_startup;
        *self = Self::new();
        self.skip_on_startup = skip_on_startup;
    }

    /// Return this state with the `completed` invariants restored
    /// (the same rules as deserialization / the JSON helpers):
    /// drop `Done` and dedupe, keeping first-occurrence order. Also
    /// restores the `seen_coach_marks` invariants (trim, drop
    /// empty, dedupe) and the `persona` invariant (trim; unknown
    /// id -> `None`, see `sanitize_persona`). No other field is
    /// touched, and no other clamping is done (unknown step names
    /// cannot occur in a typed value; steps ahead of `current`
    /// are preserved).
    /// Idempotent: a valid state is returned unchanged, so a
    /// second call is a no-op.
    ///
    /// This covers values that bypassed serde (direct field
    /// assignment, a programmatically built `Settings`); callers
    /// that hold such a value can store `state.sanitized()`.
    pub fn sanitized(mut self) -> Self {
        sanitize_completed(&mut self);
        self.seen_coach_marks = sanitize_seen_coach_marks(std::mem::take(&mut self.seen_coach_marks));
        self.persona = sanitize_persona(self.persona.take());
        self
    }
}

// -- Coach marks (T1680): pure data layer, no UI ---------------------
//
// Lesson copy targets real native UI labels (verified by grep in
// `app.rs` + the owning panel module; see module docs). `target`
// is the anchor string a future overlay will position against:
// normally the displayed label itself. The preview pane has no
// heading in `app.rs` (the `CentralPanel` in `editor_ui`), so
// `preview_intro` anchors on the transport `"Play"` button
// (`PreviewPane::ui`'s transport bar in `preview.rs`) — there is
// no "Program monitor" label in the native UI.

/// One first-run coach-mark lesson (pure data; an overlay UI is a
/// future integrator).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoachMark {
    /// Stable lesson id (`"timeline_intro"`, ...), recorded in
    /// [`OnboardingState::seen_coach_marks`] once shown.
    pub id: &'static str,
    /// Short lesson heading.
    pub title: &'static str,
    /// One- or two-sentence lesson body, naming real UI labels.
    pub body: &'static str,
    /// UI anchor name for future overlay positioning: a real
    /// displayed label (or, for the preview, its `"Play"` button)
    /// in the native UI — see the section docs above.
    pub target: &'static str,
}

/// All coach-mark lessons, in tour order.
pub const COACH_MARKS: &[CoachMark] = &[
    CoachMark {
        id: "media_pool_intro",
        title: "Media Pool",
        body: "The left panel is the Media Pool. Use Import media to add files, \
               then Add to timeline on an item to place it on the Timeline.",
        target: "Media Pool",
    },
    CoachMark {
        id: "timeline_intro",
        title: "Timeline",
        body: "The Timeline panel at the bottom holds your clips in order. \
               Select a clip to edit it; the px/s slider zooms the timeline.",
        target: "Timeline",
    },
    CoachMark {
        id: "preview_intro",
        title: "Preview",
        body: "The centre pane previews your edit. Use Play or Pause under \
               the picture to watch playback; the status line shows Playing \
               or Paused with the time and rate.",
        target: "Play",
    },
    CoachMark {
        id: "inspector_intro",
        title: "Inspector",
        body: "The right-hand Inspector panel edits the selected clip (such \
               as its name, start and duration). Select a clip on the \
               Timeline first: with nothing selected it shows No clip selected.",
        target: "Inspector",
    },
    CoachMark {
        id: "export_intro",
        title: "Export MP4...",
        body: "Use File > Export MP4... (Ctrl+E) to open the Export window \
               and render the finished edit.",
        target: "Export MP4...",
    },
    CoachMark {
        id: "export_cuts_only",
        title: "Export limits",
        body: "Export currently handles a cuts-only timeline: one video \
               track with contiguous clips. Transitions, effects, overlays \
               and text clips are not supported yet and will be reported, \
               not dropped.",
        target: "Export",
    },
    CoachMark {
        id: "templates_intro",
        title: "Templates",
        body: "View > Templates opens a gallery of ready-made layouts to \
               start from, or stay with a blank project.",
        target: "Templates",
    },
    CoachMark {
        id: "keyboard_shortcuts_intro",
        title: "Keyboard Shortcuts",
        body: "Help > Keyboard Shortcuts lists the keymap. Press ? at any \
               time to open it again.",
        target: "Keyboard Shortcuts",
    },
    CoachMark {
        id: "graphics_intro",
        title: "Graphics",
        body: "View > Graphics opens the Graphics window listing the \
               placed graphic instances. Per instance, Expand writes \
               ordinary member clips, Delete removes the instance and \
               its members, Ungroup keeps its clips as plain clips, \
               and Open master appears on linked instances.",
        target: "Graphics",
    },
    CoachMark {
        id: "essential_sound_intro",
        title: "Essential Sound",
        body: "Select an audio clip on the Timeline, then open \
               Essential Sound in the Inspector. Its Audio type combo \
               tags the clip as Dialogue, Music, SFX or Ambience \
               (None leaves it untagged); the section only edits \
               that tag.",
        target: "Essential Sound",
    },
    CoachMark {
        id: "beat_sync_intro",
        title: "Beat sync",
        body: "View > Markers opens the Markers window. Its Beat sync section \
               starts with Detect beats on the music clip, then Tracks to sync \
               and a Sync mode (Cut Video to Beats, Smart, One per Beat or \
               Preserve Duration) build the plan you preview before Apply \
               beat sync.",
        target: "Beat sync",
    },
];

const fn mark_at(index: usize) -> CoachMark {
    COACH_MARKS[index]
}

/// Lessons for the `Welcome` step: the editor-layout tour (media
/// pool, timeline, preview, inspector, export, Graphics,
/// Essential Sound, Beat sync) shown at landing.
pub const COACH_MARKS_FOR_WELCOME: &[CoachMark] = &[
    mark_at(0),
    mark_at(1),
    mark_at(2),
    mark_at(3),
    mark_at(4),
    mark_at(5),
    mark_at(8),
    mark_at(9),
    mark_at(10),
];
/// Lessons for the `Format` step: the timeline and its preview,
/// whose size/frame rate the format sets.
pub const COACH_MARKS_FOR_FORMAT: &[CoachMark] = &[mark_at(1), mark_at(2)];
/// Lessons for the `Templates` step.
pub const COACH_MARKS_FOR_TEMPLATES: &[CoachMark] = &[mark_at(6)];
/// Lessons for the `Shortcuts` step.
pub const COACH_MARKS_FOR_SHORTCUTS: &[CoachMark] = &[mark_at(7)];

/// Coach marks to offer at `step`. Every real step
/// (`Welcome..=Shortcuts`) has at least one mark; the terminal
/// `Done` step has none. Marks may recur across steps (timeline /
/// preview appear at both `Welcome` and `Format`); filter with
/// [`OnboardingState::has_seen`] before showing.
pub const fn coach_marks_for_step(step: OnboardingStep) -> &'static [CoachMark] {
    match step {
        OnboardingStep::Welcome => COACH_MARKS_FOR_WELCOME,
        OnboardingStep::Format => COACH_MARKS_FOR_FORMAT,
        OnboardingStep::Templates => COACH_MARKS_FOR_TEMPLATES,
        OnboardingStep::Shortcuts => COACH_MARKS_FOR_SHORTCUTS,
        OnboardingStep::Done => &[],
    }
}

/// Look a coach mark up by id in [`COACH_MARKS`]; `None` for
/// unknown (or empty) ids.
pub fn coach_mark_by_id(id: &str) -> Option<&'static CoachMark> {
    COACH_MARKS.iter().find(|mark| mark.id == id)
}

/// All coach marks for `step` not yet recorded seen on `state`, in
/// [`coach_marks_for_step`] (catalog) order. Combines the T1680
/// catalog with [`OnboardingState::has_seen`]; the terminal
/// [`OnboardingStep::Done`] step has no marks, so this is empty.
pub fn unseen_coach_marks(
    state: &OnboardingState,
    step: OnboardingStep,
) -> Vec<&'static CoachMark> {
    coach_marks_for_step(step)
        .iter()
        .filter(|mark| !state.has_seen(mark.id))
        .collect()
}

/// First coach mark for `step` not yet recorded seen on `state`,
/// in [`coach_marks_for_step`] (catalog) order; `None` when every
/// mark for the step has been seen (always the case for the
/// terminal [`OnboardingStep::Done`] step, which has no marks).
pub fn next_unseen_coach_mark(
    state: &OnboardingState,
    step: OnboardingStep,
) -> Option<&'static CoachMark> {
    coach_marks_for_step(step)
        .iter()
        .find(|mark| !state.has_seen(mark.id))
}

/// Coach-mark progress as `(seen, total)`: how many unique
/// catalog ids in [`COACH_MARKS`] are recorded seen on `state`,
/// over the total number of unique catalog ids. Ids are deduped
/// across steps (marks recur across steps but count once).
/// Unknown seen ids (kept in `seen_coach_marks` per
/// [`OnboardingState::mark_seen`] semantics) do not count: only
/// catalog ids present in the seen list are counted, so they
/// cannot inflate `seen` past `total`.
pub fn onboarding_coach_progress(state: &OnboardingState) -> (usize, usize) {
    let mut unique_ids: Vec<&'static str> = Vec::new();
    for mark in COACH_MARKS {
        if !unique_ids.contains(&mark.id) {
            unique_ids.push(mark.id);
        }
    }
    let seen = unique_ids.iter().filter(|id| state.has_seen(*id)).count();
    (seen, unique_ids.len())
}

/// Standalone seen-coach-marks tracker (same semantics as the
/// [`OnboardingState::seen_coach_marks`] field, which is the
/// persisted form via `settings.rs`): trim ids, ignore empty /
/// whitespace-only ones, dedupe, and record unknown non-empty ids.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoachMarksSeen {
    /// Seen coach-mark ids, first-seen order, no duplicates.
    #[serde(default, deserialize_with = "deserialize_seen_coach_marks")]
    pub seen: Vec<String>,
}

impl CoachMarksSeen {
    /// Empty tracker.
    pub fn new() -> Self {
        Self { seen: Vec::new() }
    }

    /// Record `id` as seen (trimmed, deduped; empty ignored;
    /// unknown non-empty ids recorded — see
    /// [`OnboardingState::mark_seen`]).
    pub fn mark_seen(&mut self, id: &str) {
        mark_seen_in(&mut self.seen, id);
    }

    /// Whether `id` (trimmed) has been recorded seen.
    pub fn has_seen(&self, id: &str) -> bool {
        has_seen_in(&self.seen, id)
    }

    /// Forget every seen mark.
    pub fn reset_coach_marks(&mut self) {
        self.seen.clear();
    }
}

fn mark_seen_in(seen: &mut Vec<String>, id: &str) {
    let id = id.trim();
    if !id.is_empty() && !seen.iter().any(|s| s == id) {
        seen.push(id.to_string());
    }
}

fn has_seen_in(seen: &[String], id: &str) -> bool {
    let id = id.trim();
    !id.is_empty() && seen.iter().any(|s| s == id)
}

/// `seen_coach_marks` sanitizing rules: trim each id, drop empty /
/// whitespace-only entries, dedupe keeping first-occurrence order.
/// Non-catalog ids are kept.
fn sanitize_seen_coach_marks(seen: Vec<String>) -> Vec<String> {
    let mut sanitized: Vec<String> = Vec::new();
    for id in seen {
        let id = id.trim();
        if !id.is_empty() && !sanitized.iter().any(|s| s == id) {
            sanitized.push(id.to_string());
        }
    }
    sanitized
}

/// `serde(deserialize_with)` for seen-coach-mark lists: parse,
/// then apply [`sanitize_seen_coach_marks`], so every
/// deserialization path (including the `settings.rs` embedding)
/// is sanitized. Wire shape unchanged.
fn deserialize_seen_coach_marks<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let seen = Vec::<String>::deserialize(deserializer)?;
    Ok(sanitize_seen_coach_marks(seen))
}

// -- Coach-mark overlay (T1746): rendering, lib-side ------------------
//
// One mark at a time, as a tooltip-style foreground window. The
// container mirrors the crate's proven `egui::Window` pattern (`.id`,
// `.default_width`, `.collapsible(false)`, `.anchor(...)` — e.g.
// `templates.rs` preview, `app.rs` unsaved-changes dialog) with
// bool flags captured in the closure and applied after `show`,
// like the `app.rs` wizard / `templates.rs` preview button rows;
// the outcome is the returned [`CoachOverlayAction`] (no callbacks,
// no state mutation — the app-mount follow-up applies it).
// `Window::anchor`/`constrain_to`/`title_bar`/`order` are egui
// 0.29 APIs (verified in the vendored egui 0.29.1 `window.rs`);
// no `Area::new` / `.fixed_pos` usage exists in this crate yet.

/// Width (px) the coach-mark tooltip window is laid out at.
pub const COACH_TOOLTIP_WIDTH: f32 = 280.0;

/// Estimated tooltip height (px) used only for the flip/clamp
/// decision in [`coach_tooltip_rect`]: the rendered window
/// auto-sizes to its content (title + wrapped body + progress +
/// buttons), so the estimate just needs to be in the right range.
pub const COACH_TOOLTIP_ESTIMATED_HEIGHT: f32 = 176.0;

/// Screen margin (px) kept around a placed tooltip: the tooltip
/// is clamped inside the screen shrunk by this margin on each side.
pub const COACH_TOOLTIP_MARGIN: f32 = 8.0;

/// Gap (px) between the anchor rect and the tooltip when placed
/// below it (or above it, after a flip).
pub const COACH_TOOLTIP_GAP: f32 = 8.0;

/// What the user asked for on a coach-mark overlay frame.
/// Returned by [`show_coach_mark`] / [`render_coach_mark_overlay`];
/// the caller applies it (record the mark seen, advance to the
/// next mark, or end the tour). [`CoachOverlayAction::None`] is
/// every frame without a button click.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CoachOverlayAction {
    /// No button clicked this frame.
    None,
    /// Primary ("Next") button on a non-last mark.
    Next,
    /// "Dismiss" button: end the tour now.
    Dismiss,
    /// Primary ("Finish") button on the last mark.
    Finish,
}

/// Primary-button action for `progress` (`(current, total)`,
/// 1-based current): `Finish` on the last mark, else `Next`.
/// A degenerate `(0, 0)` / zero total is never last.
fn coach_primary_action(progress: (usize, usize)) -> CoachOverlayAction {
    if progress.1 > 0 && progress.0 >= progress.1 {
        CoachOverlayAction::Finish
    } else {
        CoachOverlayAction::Next
    }
}

fn coach_finite_or(value: f32, fallback: f32) -> f32 {
    if value.is_finite() {
        value
    } else {
        fallback
    }
}

/// Normalize a rect for placement math: non-finite coordinates
/// fall back to `0.0` (min) / the sanitized min (max), and each
/// axis is swapped so `min <= max`.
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

/// Tooltip size for placement: non-finite or negative extents
/// become `0.0` (a zero-size tooltip still has a position).
fn coach_sanitized_size(size: egui::Vec2) -> egui::Vec2 {
    let extent = |value: f32| {
        if value.is_finite() && value > 0.0 {
            value
        } else {
            0.0
        }
    };
    egui::Vec2::new(extent(size.x), extent(size.y))
}

/// Screen shrunk by [`COACH_TOOLTIP_MARGIN`] per axis, with the
/// margin clamped to half the axis size so a tiny screen (smaller
/// than twice the margin) collapses to a line/point instead of
/// inverting. `screen` must already be sanitized.
fn coach_inner_rect(screen: egui::Rect) -> egui::Rect {
    let margin_x = COACH_TOOLTIP_MARGIN.min(screen.width() * 0.5);
    let margin_y = COACH_TOOLTIP_MARGIN.min(screen.height() * 0.5);
    egui::Rect::from_min_max(
        egui::Pos2::new(screen.min.x + margin_x, screen.min.y + margin_y),
        egui::Pos2::new(screen.max.x - margin_x, screen.max.y - margin_y),
    )
}

/// Clamp `desired` into `low..=high`; when the tooltip is larger
/// than the inner rect (`high < low`) pin to `low` (the inner
/// min), so at least its top-left stays on screen.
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

/// Clamp a tooltip whose desired top-left is `desired_min` inside
/// `inner`, preserving `size`.
fn coach_clamp_tooltip_min(
    desired_min: egui::Pos2,
    size: egui::Vec2,
    inner: egui::Rect,
) -> egui::Rect {
    let x = coach_clamp_axis(desired_min.x, inner.min.x, inner.max.x - size.x);
    let y = coach_clamp_axis(desired_min.y, inner.min.y, inner.max.y - size.y);
    egui::Rect::from_min_size(egui::Pos2::new(x, y), size)
}

/// Tooltip rect centred on `screen_rect`, clamped inside the
/// 8px-margin inner rect (the `anchor: None` placement).
fn coach_centered_tooltip_rect(tooltip_size: egui::Vec2, screen_rect: egui::Rect) -> egui::Rect {
    let screen = coach_sanitized_rect(screen_rect);
    let size = coach_sanitized_size(tooltip_size);
    let desired = egui::Pos2::new(
        (screen.min.x + screen.max.x) * 0.5 - size.x * 0.5,
        (screen.min.y + screen.max.y) * 0.5 - size.y * 0.5,
    );
    coach_clamp_tooltip_min(desired, size, coach_inner_rect(screen))
}

/// Place a tooltip of `tooltip_size` for `anchor` inside
/// `screen_rect` (pure math; no egui state is touched).
///
/// Algorithm, in order:
///
/// 1. Sanitize inputs: rects are normalized per axis (non-finite
///    coordinates fall back to `0.0` / the sanitized min), and
///    tooltip extents that are non-finite or negative become
///    `0.0`. The returned rect always has exactly the sanitized
///    `tooltip_size`, even when it cannot fit.
/// 2. Inner rect = `screen_rect` shrunk by
///    [`COACH_TOOLTIP_MARGIN`] (8px) per side, the margin clamped
///    to half the screen size per axis so a tiny screen collapses
///    to a line/point instead of inverting.
/// 3. Preferred vertical placement is below the anchor:
///    `y = anchor.max.y + GAP`, `x = anchor.min.x` (left-aligned
///    with the anchor). If the tooltip bottom would pass the
///    inner rect's bottom, flip above the anchor:
///    `y = anchor.min.y - GAP - tooltip_size.y` (only when that
///    `y` is still at/inside the inner top).
/// 4. If neither side fits (tall anchor or tooltip), fall back
///    to the below-anchor `y`, clamped into the inner rect.
/// 5. Clamp `x` (and the fallback `y`) into the inner rect. When
///    the tooltip is larger than the inner rect on an axis it is
///    pinned to the inner min on that axis and overflows the far
///    edge — unavoidable on a screen smaller than the tooltip.
pub fn coach_tooltip_rect(
    anchor: egui::Rect,
    tooltip_size: egui::Vec2,
    screen_rect: egui::Rect,
) -> egui::Rect {
    let screen = coach_sanitized_rect(screen_rect);
    let anchor = coach_sanitized_rect(anchor);
    let size = coach_sanitized_size(tooltip_size);
    let inner = coach_inner_rect(screen);

    let below_y = anchor.max.y + COACH_TOOLTIP_GAP;
    let above_y = anchor.min.y - COACH_TOOLTIP_GAP - size.y;
    let desired_y = if below_y + size.y <= inner.max.y {
        below_y
    } else if above_y >= inner.min.y {
        above_y
    } else {
        below_y
    };
    coach_clamp_tooltip_min(
        egui::Pos2::new(anchor.min.x, desired_y),
        size,
        inner,
    )
}

/// Render one coach mark as a foreground tooltip window and
/// return the [`CoachOverlayAction`] for this frame.
///
/// `anchor` is the already-resolved screen rect of
/// [`CoachMark::target`] (resolving the label to a rect is the
/// app-mount follow-up's job); `None` centres the tooltip on
/// `screen_rect`. Placement uses [`coach_tooltip_rect`] with the
/// estimated tooltip size ([`COACH_TOOLTIP_WIDTH`] x
/// [`COACH_TOOLTIP_ESTIMATED_HEIGHT`]); the window itself
/// auto-sizes to its content. `progress` is `(current, total)`
/// with a 1-based current, shown as `"Step {current} of {total}"`
/// verbatim; on the last mark the primary button reads "Finish"
/// and yields [`CoachOverlayAction::Finish`] instead of
/// [`CoachOverlayAction::Next`]. Nothing is recorded/mutated —
/// apply the returned action in the caller.
pub fn render_coach_mark_overlay(
    ctx: &egui::Context,
    mark: &CoachMark,
    anchor: Option<egui::Rect>,
    screen_rect: egui::Rect,
    progress: (usize, usize),
) -> CoachOverlayAction {
    let screen = coach_sanitized_rect(screen_rect);
    let tooltip_size = egui::vec2(COACH_TOOLTIP_WIDTH, COACH_TOOLTIP_ESTIMATED_HEIGHT);
    let rect = match anchor {
        Some(anchor) => coach_tooltip_rect(anchor, tooltip_size, screen),
        None => coach_centered_tooltip_rect(tooltip_size, screen),
    };
    let primary = coach_primary_action(progress);
    let primary_label = if primary == CoachOverlayAction::Finish {
        "Finish"
    } else {
        "Next"
    };

    let mut action = CoachOverlayAction::None;
    // `Window::anchor(LEFT_TOP, offset)` puts the window's
    // top-left at the constrain rect's top-left plus `offset`
    // (and makes it immovable), so offset from our screen's min.
    let offset = egui::vec2(rect.min.x - screen.min.x, rect.min.y - screen.min.y);
    egui::Window::new("")
        .id(egui::Id::new("openeditor.coach-mark"))
        .title_bar(false)
        .collapsible(false)
        .resizable(false)
        .order(egui::Order::Foreground)
        .default_width(COACH_TOOLTIP_WIDTH)
        .constrain_to(screen)
        .anchor(egui::Align2::LEFT_TOP, offset)
        .show(ctx, |ui| {
            ui.label(egui::RichText::new(mark.title).strong());
            ui.add(egui::Label::new(mark.body).wrap());
            ui.label(format!("Step {} of {}", progress.0, progress.1));
            ui.horizontal(|ui| {
                if ui.button(primary_label).clicked() {
                    action = primary;
                }
                if ui.button("Dismiss").clicked() {
                    action = CoachOverlayAction::Dismiss;
                }
            });
        });
    action
}

/// [`render_coach_mark_overlay`] with the screen rect taken from
/// `ctx` (`ctx.screen_rect()`): the per-frame entry point for the
/// app-mount follow-up. See that fn for `anchor` / `progress`
/// semantics and the returned action.
pub fn show_coach_mark(
    ctx: &egui::Context,
    mark: &CoachMark,
    anchor: Option<egui::Rect>,
    progress: (usize, usize),
) -> CoachOverlayAction {
    render_coach_mark_overlay(ctx, mark, anchor, ctx.screen_rect(), progress)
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

/// Distinct real content steps recorded in `completed`: the shared
/// count behind [`progress_fraction`] and
/// [`onboarding_completed_count`]. Counts canonical
/// `ONBOARDING_STEPS[..step_count()]` present in `completed` via
/// `contains`, so duplicate or terminal `Done` entries in a
/// programmatically assigned, unsanitized `completed` cannot
/// inflate it (unlike `completed.len()`).
fn completed_real_count(state: &OnboardingState) -> usize {
    let total = step_count();
    ONBOARDING_STEPS[..total]
        .iter()
        .filter(|&step| state.completed.contains(&step))
        .count()
}

/// Number of distinct real content steps (`Welcome..=Shortcuts`)
/// recorded in `completed`, counted exactly as in
/// [`progress_fraction`] (via the shared `completed_real_count`): duplicate
/// entries count once and a `Done` entry never counts. Ranges over
/// `0..=step_count()`.
///
/// Unlike `progress_fraction`, this applies no `Done` shortcut: it
/// counts only steps actually recorded in `completed`. A genuine or
/// skipped `Done` state records all real steps, so it counts
/// `step_count()`; a bare `Done` state with an empty `completed`
/// (e.g. loaded JSON pinning `current` to `Done`) counts `0` even
/// though `progress_fraction` reports `1.0` for it.
pub fn onboarding_completed_count(state: &OnboardingState) -> usize {
    completed_real_count(state)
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
    let completed_real = completed_real_count(state);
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

// -- Wizard pager transitions (T1872) ---------------------------------
//
// Free-function pager over [`ONBOARDING_STEPS`] order, distinct from
// the saturating [`OnboardingStep::next`] / [`next_step_title`] (which
// map `Done` to itself): here the terminal `Done` has no next step
// (`None`) and the first step (`Welcome`) has no previous step.

/// The step after `state.current()` in [`ONBOARDING_STEPS`] order
/// (`Welcome` -> `Format` -> ... -> `Shortcuts` -> `Done`), or `None`
/// at the terminal `Done`. Pure query: `state` is not mutated (in
/// particular `completed` is unchanged); use [`advance_onboarding`]
/// to move and record completion.
pub fn next_onboarding_step(state: &OnboardingState) -> Option<OnboardingStep> {
    let position = ONBOARDING_STEPS
        .iter()
        .position(|step| *step == state.current())?;
    ONBOARDING_STEPS.get(position + 1).copied()
}

/// The step before `state.current()` in [`ONBOARDING_STEPS`] order
/// (`Done` -> `Shortcuts` -> ... -> `Welcome`), or `None` at the
/// first step (`Welcome`). Pure query: `state` is not mutated and
/// `completed` is unchanged (going back does not un-complete a
/// step); a caller that wants to return to the previous step assigns
/// `state.current` itself.
pub fn previous_onboarding_step(state: &OnboardingState) -> Option<OnboardingStep> {
    let position = ONBOARDING_STEPS
        .iter()
        .position(|step| *step == state.current())?;
    let previous = position.checked_sub(1)?;
    ONBOARDING_STEPS.get(previous).copied()
}

/// Advance one step: mark the current step completed and move to the
/// next step in [`ONBOARDING_STEPS`] order, returning the new current
/// step (`Some(Done)` when advancing from `Shortcuts`). At the
/// terminal `Done` this is a no-op returning `None` (`current` and
/// `completed` unchanged).
///
/// There is no separate `mark_completed` helper in this file, so this
/// delegates to [`OnboardingState::advance`], which pushes the
/// current step onto `completed` only if not already present (deduped,
/// `Done` never recorded) and then moves `current` to the next step.
pub fn advance_onboarding(state: &mut OnboardingState) -> Option<OnboardingStep> {
    if state.current() == OnboardingStep::Done {
        return None;
    }
    state.advance();
    Some(state.current())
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
/// bools, and `Vec`s of enums/strings with derived `Serialize` — so a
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
        assert!(state.seen_coach_marks.is_empty());
        assert_eq!(state.persona, None);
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
            seen_coach_marks: Vec::new(),
            persona: None,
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
            seen_coach_marks: Vec::new(),
            persona: None,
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
    fn t1872_next_and_previous_walk_onboarding_steps_in_order() {
        // Next/previous follow ONBOARDING_STEPS order for every step;
        // Done has no next and Welcome has no previous. Both are pure
        // queries: the state (incl. `completed`) is unchanged.
        for (index, step) in ONBOARDING_STEPS.iter().enumerate() {
            let mut state = OnboardingState::new();
            state.current = *step;
            let before = state.clone();
            assert_eq!(
                next_onboarding_step(&state),
                ONBOARDING_STEPS.get(index + 1).copied(),
                "next after {}",
                step.id()
            );
            assert_eq!(
                previous_onboarding_step(&state),
                if index == 0 {
                    None
                } else {
                    Some(ONBOARDING_STEPS[index - 1])
                },
                "previous before {}",
                step.id()
            );
            assert_eq!(state, before, "queries must not mutate state");
        }

        // Explicit endpoints.
        let fresh = OnboardingState::new();
        assert_eq!(fresh.current(), Welcome);
        assert_eq!(next_onboarding_step(&fresh), Some(Format));
        assert_eq!(previous_onboarding_step(&fresh), None);
        let mut done = OnboardingState::new();
        done.current = Done;
        assert_eq!(next_onboarding_step(&done), None);
        assert_eq!(previous_onboarding_step(&done), Some(Shortcuts));
    }

    #[test]
    fn t1872_advance_onboarding_walks_welcome_to_done_and_stays_there() {
        let mut state = OnboardingState::new();
        assert_eq!(previous_onboarding_step(&state), None);

        // Walk Welcome -> Format -> Templates -> Shortcuts -> Done,
        // each call returning the new current step.
        let mut walked = Vec::new();
        while let Some(step) = advance_onboarding(&mut state) {
            walked.push(step);
        }
        assert_eq!(walked, vec![Format, Templates, Shortcuts, Done]);
        assert_eq!(state.current(), Done);
        assert!(state.is_complete());
        assert_eq!(state.completed, vec![Welcome, Format, Templates, Shortcuts]);
        assert!(!state.is_completed(Done));

        // At Done: no next step, previous is Shortcuts, and further
        // advances are no-ops returning None.
        assert_eq!(next_onboarding_step(&state), None);
        assert_eq!(previous_onboarding_step(&state), Some(Shortcuts));
        let at_done = state.clone();
        assert_eq!(advance_onboarding(&mut state), None);
        assert_eq!(state, at_done);
    }

    #[test]
    fn t1872_advance_onboarding_marks_completed_deduped() {
        // Current already recorded completed (direct assignment):
        // advancing must not duplicate it.
        let mut state = OnboardingState::new();
        state.completed = vec![Welcome];
        assert_eq!(advance_onboarding(&mut state), Some(Format));
        assert_eq!(state.completed, vec![Welcome]);
        assert_eq!(state.current(), Format);

        // The next advance records Format exactly once.
        assert_eq!(advance_onboarding(&mut state), Some(Templates));
        assert_eq!(state.completed, vec![Welcome, Format]);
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
            seen_coach_marks: Vec::new(),
            persona: None,
        };
        assert_eq!(progress_fraction(&dirty), 0.5);

        let overfull = OnboardingState {
            current: Templates,
            completed: vec![
                Welcome, Format, Templates, Shortcuts, Welcome, Format, Templates, Shortcuts,
            ],
            skip_on_startup: false,
            skipped: false,
            seen_coach_marks: Vec::new(),
            persona: None,
        };
        assert_eq!(progress_fraction(&overfull), 1.0);
    }

    #[test]
    fn t2140_onboarding_completed_count_fresh_partial_and_done() {
        // Fresh: nothing recorded yet.
        let mut state = OnboardingState::new();
        assert_eq!(onboarding_completed_count(&state), 0);

        // Partial: each advance records one more distinct real step.
        state.advance();
        assert_eq!(onboarding_completed_count(&state), 1);
        state.advance();
        assert_eq!(state.completed, vec![Welcome, Format]);
        assert_eq!(onboarding_completed_count(&state), 2);
        state.advance();
        assert_eq!(onboarding_completed_count(&state), 3);

        // Genuinely reaching Done records all 4 real steps.
        state.advance();
        assert_eq!(state.current(), Done);
        assert_eq!(onboarding_completed_count(&state), 4);
        assert_eq!(onboarding_completed_count(&state), step_count());

        // Skipping to Done also records all 4 real steps.
        let mut skipped = OnboardingState::new();
        skipped.skip();
        assert_eq!(onboarding_completed_count(&skipped), 4);

        // No Done shortcut (unlike `progress_fraction`): a bare Done
        // state whose `completed` is empty counts 0 recorded steps,
        // even though its progress fraction is 1.0.
        let done_bare =
            state_from_json(r#"{"current":"Done","completed":[]}"#).expect("parses");
        assert_eq!(done_bare.current(), Done);
        assert_eq!(progress_fraction(&done_bare), 1.0);
        assert_eq!(onboarding_completed_count(&done_bare), 0);
    }

    #[test]
    fn t2140_onboarding_completed_count_duplicates_and_dirty() {
        // Sanitized path: duplicates (and Done) are dropped on load,
        // so each real step counts once.
        let loaded = state_from_json(
            r#"{"current":"Templates","completed":["Welcome","Welcome","Format","Done","Format"]}"#,
        )
        .expect("parses");
        assert_eq!(loaded.completed, vec![Welcome, Format]);
        assert_eq!(onboarding_completed_count(&loaded), 2);

        // Only Done entries sanitize away to nothing counted.
        let loaded =
            state_from_json(r#"{"current":"Welcome","completed":["Done","Done"]}"#)
                .expect("parses");
        assert!(loaded.completed.is_empty());
        assert_eq!(onboarding_completed_count(&loaded), 0);

        // Dirty path: a programmatically assigned unsanitized
        // `completed` (direct struct literal, bypassing serde) still
        // counts distinct canonical real steps only — duplicates and
        // the terminal Done entry do not inflate the count. Matches
        // the numerator `progress_fraction` uses for this state.
        let dirty = OnboardingState {
            current: Templates,
            completed: vec![Welcome, Welcome, Format, Format, Done],
            skip_on_startup: false,
            skipped: false,
            seen_coach_marks: Vec::new(),
            persona: None,
        };
        assert_eq!(onboarding_completed_count(&dirty), 2);
        assert_eq!(
            onboarding_completed_count(&dirty) as f32 / step_count() as f32,
            progress_fraction(&dirty)
        );

        // Overfull dirty state: every real step repeated still
        // counts `step_count()`, never `completed.len()`.
        let overfull = OnboardingState {
            current: Templates,
            completed: vec![
                Welcome, Format, Templates, Shortcuts, Welcome, Format, Templates, Shortcuts,
            ],
            skip_on_startup: false,
            skipped: false,
            seen_coach_marks: Vec::new(),
            persona: None,
        };
        assert_eq!(onboarding_completed_count(&overfull), step_count());
        assert_eq!(onboarding_completed_count(&overfull), 4);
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

    #[test]
    fn t1680_coach_mark_catalog_ids_unique_and_lookup() {
        assert_eq!(COACH_MARKS.len(), 11);
        let mut ids: Vec<&str> = Vec::new();
        for mark in COACH_MARKS {
            assert!(!mark.id.is_empty());
            assert!(!mark.title.is_empty(), "{}", mark.id);
            assert!(!mark.body.is_empty(), "{}", mark.id);
            assert!(!mark.target.is_empty(), "{}", mark.id);
            assert!(!ids.contains(&mark.id), "duplicate id {}", mark.id);
            ids.push(mark.id);
            // Round-trip through the by-id lookup.
            assert_eq!(coach_mark_by_id(mark.id), Some(mark));
        }
        assert_eq!(coach_mark_by_id("timeline_intro").map(|m| m.title), Some("Timeline"));
        assert_eq!(coach_mark_by_id("export_cuts_only").map(|m| m.target), Some("Export"));
        // T2884: appended at the end of the catalog (ids stable,
        // append-only — earlier indices never move).
        assert_eq!(COACH_MARKS[8].id, "graphics_intro");
        assert_eq!(coach_mark_by_id("graphics_intro").map(|m| m.title), Some("Graphics"));
        assert_eq!(coach_mark_by_id("graphics_intro").map(|m| m.target), Some("Graphics"));
        assert_eq!(COACH_MARKS[9].id, "essential_sound_intro");
        assert_eq!(
            coach_mark_by_id("essential_sound_intro").map(|m| m.title),
            Some("Essential Sound")
        );
        assert_eq!(
            coach_mark_by_id("essential_sound_intro").map(|m| m.target),
            Some("Essential Sound")
        );
        // T2936: appended at the end of the catalog (append-only).
        assert_eq!(COACH_MARKS[10].id, "beat_sync_intro");
        assert_eq!(coach_mark_by_id("beat_sync_intro").map(|m| m.title), Some("Beat sync"));
        assert_eq!(
            coach_mark_by_id("beat_sync_intro").map(|m| m.target),
            Some("Beat sync")
        );
        assert_eq!(coach_mark_by_id("no_such_mark"), None);
        assert_eq!(coach_mark_by_id(""), None);
    }

    #[test]
    fn t1680_coach_mark_targets_are_real_native_ui_labels() {
        // Every target is a string verified present in `app.rs`
        // (or, for panels `app.rs` only hosts, the owning module):
        // "Media Pool" heading (`MediaPool::show_panel` in
        // media_pool.rs; panel id "media_pool_panel" in
        // `editor_ui`), "Timeline" heading (`editor_ui`'s
        // timeline panel in app.rs), "Play" transport button
        // (`PreviewPane::ui` in preview.rs; the preview pane has
        // no heading in app.rs), "Inspector" heading
        // (`render_inspector` in inspector.rs), "Export MP4..."
        // (File-menu item in `menu_bar`), "Export" (`export_window`
        // title), "Templates" (`WINDOW_TOGGLE_DEFS` /
        // `templates_window`), "Keyboard Shortcuts" (Help-menu
        // item in `menu_bar`), "Graphics" (`WINDOW_TOGGLE_DEFS`
        // View/Window entry + `graphic_instances_window` title,
        // window id "openeditor.graphics", in app.rs), and
        // "Essential Sound" (`render_essential_sound_section`'s
        // collapsing header in inspector.rs; T2884 anchors), and
        // "Beat sync" (`render_beat_sync_section`'s label in the
        // "Markers" window, window id "openeditor.markers", in
        // app.rs; T2936 anchor).
        let targets: Vec<&str> = COACH_MARKS.iter().map(|m| m.target).collect();
        assert_eq!(
            targets,
            vec![
                "Media Pool",
                "Timeline",
                "Play",
                "Inspector",
                "Export MP4...",
                "Export",
                "Templates",
                "Keyboard Shortcuts",
                "Graphics",
                "Essential Sound",
                "Beat sync",
            ]
        );
        // No invented labels.
        assert!(!targets.contains(&"Program monitor"));
        assert!(!targets.contains(&"Preview"));
        for mark in COACH_MARKS {
            assert!(!mark.body.contains("Program monitor"), "{}", mark.id);
        }
        assert!(coach_mark_by_id("timeline_intro")
            .expect("exists")
            .body
            .contains("Timeline"));
        assert!(coach_mark_by_id("export_intro")
            .expect("exists")
            .body
            .contains("Export MP4..."));
        // T2884 bodies name the real controls they point at.
        let graphics = coach_mark_by_id("graphics_intro").expect("exists");
        assert!(graphics.body.contains("Graphics"), "{}", graphics.id);
        assert!(graphics.body.contains("Expand"), "{}", graphics.id);
        assert!(graphics.body.contains("Ungroup"), "{}", graphics.id);
        let essential = coach_mark_by_id("essential_sound_intro").expect("exists");
        assert!(essential.body.contains("Essential Sound"), "{}", essential.id);
        assert!(essential.body.contains("Audio type"), "{}", essential.id);
        assert!(essential.body.contains("Dialogue"), "{}", essential.id);
        // T2936 body names the real controls it points at.
        let beat_sync = coach_mark_by_id("beat_sync_intro").expect("exists");
        assert!(beat_sync.body.contains("Beat sync"), "{}", beat_sync.id);
        assert!(beat_sync.body.contains("Detect beats"), "{}", beat_sync.id);
        assert!(beat_sync.body.contains("Tracks to sync"), "{}", beat_sync.id);
        assert!(beat_sync.body.contains("Sync mode"), "{}", beat_sync.id);
        assert!(beat_sync.body.contains("Apply beat sync"), "{}", beat_sync.id);
    }

    #[test]
    fn t1680_coach_marks_for_step_coverage_and_exact_mapping() {
        // Every real step has >= 1 mark; terminal Done has none.
        for step in ONBOARDING_STEPS[..ONBOARDING_STEPS.len() - 1].iter() {
            assert!(
                !coach_marks_for_step(*step).is_empty(),
                "step {} must have >= 1 coach mark",
                step.id()
            );
        }
        assert!(coach_marks_for_step(Done).is_empty());

        let ids_for = |step: OnboardingStep| -> Vec<&str> {
            coach_marks_for_step(step).iter().map(|m| m.id).collect()
        };
        assert_eq!(
            ids_for(Welcome),
            vec![
                "media_pool_intro",
                "timeline_intro",
                "preview_intro",
                "inspector_intro",
                "export_intro",
                "export_cuts_only",
                // T2884: appended at the end of the Welcome tour.
                "graphics_intro",
                "essential_sound_intro",
                // T2936: appended at the end of the Welcome tour.
                "beat_sync_intro",
            ]
        );
        assert_eq!(ids_for(Format), vec!["timeline_intro", "preview_intro"]);
        assert_eq!(ids_for(Templates), vec!["templates_intro"]);
        assert_eq!(ids_for(Shortcuts), vec!["keyboard_shortcuts_intro"]);
        assert!(ids_for(Done).is_empty());

        // Every catalog mark is reachable from some step, and step
        // slices only reference catalog entries.
        for mark in COACH_MARKS {
            assert!(
                ONBOARDING_STEPS
                    .iter()
                    .any(|step| coach_marks_for_step(*step).contains(mark)),
                "{} unreachable from any step",
                mark.id
            );
        }
        for step in ONBOARDING_STEPS.iter() {
            for mark in coach_marks_for_step(*step) {
                assert!(COACH_MARKS.contains(mark));
            }
        }
    }

    #[test]
    fn t1680_mark_seen_has_seen_and_reset_coach_marks_on_state() {
        let mut state = OnboardingState::new();
        assert!(!state.has_seen("timeline_intro"));
        assert!(!state.has_seen(""));
        assert!(!state.has_seen("   "));

        state.mark_seen("timeline_intro");
        assert!(state.has_seen("timeline_intro"));
        assert!(state.has_seen(" timeline_intro "), "lookup trims");
        assert_eq!(state.seen_coach_marks, vec!["timeline_intro".to_string()]);

        // Dedupe (also after trimming).
        state.mark_seen("timeline_intro");
        state.mark_seen("  timeline_intro  ");
        assert_eq!(state.seen_coach_marks.len(), 1);

        // Unknown non-empty ids are still recorded (forward compat).
        state.mark_seen("future_renamed_mark");
        assert!(state.has_seen("future_renamed_mark"));

        // Empty / whitespace-only ids are ignored.
        state.mark_seen("");
        state.mark_seen("   ");
        assert_eq!(state.seen_coach_marks.len(), 2);
        assert!(!state.has_seen(""));

        // reset_coach_marks clears only the marks.
        state.advance();
        state.reset_coach_marks();
        assert!(state.seen_coach_marks.is_empty());
        assert!(!state.has_seen("timeline_intro"));
        assert_eq!(state.current(), Format);
        assert_eq!(state.completed, vec![Welcome]);

        // Full reset() also clears seen marks.
        state.mark_seen("timeline_intro");
        state.reset();
        assert!(state.seen_coach_marks.is_empty());
        assert_eq!(state.current(), Welcome);
    }

    #[test]
    fn t1680_seen_coach_marks_serde_roundtrip_and_legacy_json() {
        // Round-trip preserves seen marks.
        let mut state = OnboardingState::new();
        state.mark_seen("timeline_intro");
        state.mark_seen("export_intro");
        let json = state_to_json(&state);
        assert!(json.contains("\"seen_coach_marks\""), "json: {json}");
        assert_eq!(state_from_json(&json).expect("round-trips"), state);

        // Legacy JSON without the field (pre-T1680) loads empty —
        // additive #[serde(default)], settings.rs embedding included.
        let legacy = state_from_json(r#"{"current":"Templates","completed":["Welcome"]}"#)
            .expect("legacy parses");
        assert_eq!(legacy.current(), Templates);
        assert!(legacy.seen_coach_marks.is_empty());
        assert_eq!(
            state_from_json("{}").expect("empty parses"),
            OnboardingState::new()
        );

        // Loaded lists are sanitized on the way in: trimmed,
        // empties dropped, deduped (first occurrence); unknown ids kept.
        let loaded = state_from_json(
            r#"{"seen_coach_marks":[" timeline_intro ","","timeline_intro","  ","future_mark","export_intro"]}"#,
        )
        .expect("parses");
        assert_eq!(
            loaded.seen_coach_marks,
            vec![
                "timeline_intro".to_string(),
                "future_mark".to_string(),
                "export_intro".to_string(),
            ]
        );

        // Direct serde (settings.rs path) sanitizes identically.
        let direct: OnboardingState =
            serde_json::from_str(r#"{"seen_coach_marks":["a","a"," b ",""]}"#)
                .expect("parses");
        assert_eq!(
            direct.seen_coach_marks,
            vec!["a".to_string(), "b".to_string()]
        );

        // sanitized() covers programmatic assignment; valid unchanged.
        let mut dirty = OnboardingState::new();
        dirty.seen_coach_marks = vec![" x ".to_string(), String::new(), "x".to_string()];
        let cleaned = dirty.clone().sanitized();
        assert_eq!(cleaned.seen_coach_marks, vec!["x".to_string()]);
        assert_eq!(cleaned.clone().sanitized(), cleaned);
        assert_eq!(state.clone().sanitized(), state);
    }

    #[test]
    fn t1680_coach_marks_seen_standalone_tracker() {
        let mut seen = CoachMarksSeen::new();
        assert_eq!(seen, CoachMarksSeen::default());
        assert!(!seen.has_seen("timeline_intro"));

        seen.mark_seen("timeline_intro");
        seen.mark_seen("timeline_intro");
        seen.mark_seen(" unknown_future ");
        seen.mark_seen("");
        assert!(seen.has_seen("timeline_intro"));
        assert!(seen.has_seen("unknown_future"));
        assert_eq!(seen.seen.len(), 2);

        // Serde: legacy {} loads empty; dirty lists sanitize.
        let legacy: CoachMarksSeen = serde_json::from_str("{}").expect("parses");
        assert_eq!(legacy, CoachMarksSeen::new());
        let dirty: CoachMarksSeen =
            serde_json::from_str(r#"{"seen":[" a ","a",""]}"#).expect("parses");
        assert_eq!(dirty.seen, vec!["a".to_string()]);
        let json = serde_json::to_string(&seen).expect("serializes");
        let back: CoachMarksSeen = serde_json::from_str(&json).expect("parses back");
        assert_eq!(back, seen);

        seen.reset_coach_marks();
        assert!(seen.seen.is_empty());
        assert!(!seen.has_seen("timeline_intro"));
    }

    #[test]
    fn t1827_unseen_and_next_unseen_fresh_then_first_seen_skipped() {
        let mut state = OnboardingState::new();

        // Fresh state: every mark for every real step is unseen,
        // in catalog order, and next is the first mark for the step.
        for step in ONBOARDING_STEPS[..ONBOARDING_STEPS.len() - 1].iter() {
            let expected: Vec<&str> =
                coach_marks_for_step(*step).iter().map(|m| m.id).collect();
            let unseen: Vec<&str> =
                unseen_coach_marks(&state, *step).iter().map(|m| m.id).collect();
            assert_eq!(unseen, expected, "step {}", step.id());
            assert_eq!(
                next_unseen_coach_mark(&state, *step).map(|m| m.id),
                expected.first().copied(),
                "step {}",
                step.id()
            );
        }
        assert_eq!(
            next_unseen_coach_mark(&state, Welcome).map(|m| m.id),
            Some("media_pool_intro")
        );
        assert_eq!(onboarding_coach_progress(&state), (0, COACH_MARKS.len()));

        // After marking the first Welcome mark seen, it is skipped:
        // next/unseen advance to the following catalog marks.
        state.mark_seen("media_pool_intro");
        assert_eq!(
            next_unseen_coach_mark(&state, Welcome).map(|m| m.id),
            Some("timeline_intro")
        );
        let unseen_welcome: Vec<&str> = unseen_coach_marks(&state, Welcome)
            .iter()
            .map(|m| m.id)
            .collect();
        assert_eq!(
            unseen_welcome,
            vec![
                "timeline_intro",
                "preview_intro",
                "inspector_intro",
                "export_intro",
                "export_cuts_only",
                "graphics_intro",
                "essential_sound_intro",
                "beat_sync_intro",
            ]
        );
        // Format does not contain media_pool_intro, so unaffected.
        assert_eq!(
            next_unseen_coach_mark(&state, Format).map(|m| m.id),
            Some("timeline_intro")
        );
        assert_eq!(onboarding_coach_progress(&state), (1, COACH_MARKS.len()));

        // timeline_intro recurs at Welcome and Format: once seen it
        // is skipped at both steps.
        state.mark_seen("timeline_intro");
        assert_eq!(
            next_unseen_coach_mark(&state, Welcome).map(|m| m.id),
            Some("preview_intro")
        );
        assert_eq!(
            next_unseen_coach_mark(&state, Format).map(|m| m.id),
            Some("preview_intro")
        );
        assert_eq!(onboarding_coach_progress(&state), (2, COACH_MARKS.len()));
    }

    #[test]
    fn t1827_done_step_empty_and_unknown_seen_ids_do_not_count_in_progress() {
        let mut state = OnboardingState::new();

        // Done has no marks, seen or not.
        assert_eq!(next_unseen_coach_mark(&state, Done), None);
        assert!(unseen_coach_marks(&state, Done).is_empty());

        // Unknown ids are recorded seen (T1680 forward compat) but
        // must not count toward catalog progress nor hide any mark.
        state.mark_seen("future_renamed_mark");
        state.mark_seen("  another_unknown_mark  ");
        assert!(state.has_seen("future_renamed_mark"));
        assert_eq!(
            onboarding_coach_progress(&state),
            (0, COACH_MARKS.len()),
            "unknown seen ids must not count"
        );
        assert_eq!(
            unseen_coach_marks(&state, Welcome).len(),
            coach_marks_for_step(Welcome).len()
        );
        assert_eq!(
            next_unseen_coach_mark(&state, Welcome).map(|m| m.id),
            Some("media_pool_intro")
        );

        // One real catalog id counts exactly once, however often
        // (or however messily) it was recorded.
        state.mark_seen("timeline_intro");
        state.mark_seen(" timeline_intro ");
        state.seen_coach_marks.push("timeline_intro".to_string());
        assert_eq!(onboarding_coach_progress(&state), (1, COACH_MARKS.len()));
        // timeline_intro recurs across steps but is a single unique
        // catalog id: progress is 1 of total, not per-step.
        assert_eq!(
            next_unseen_coach_mark(&state, Format).map(|m| m.id),
            Some("preview_intro")
        );
        assert_eq!(onboarding_coach_progress(&state).1, COACH_MARKS.len());
        assert_eq!(onboarding_coach_progress(&state).1, 11);

        // Marking every catalog mark seen completes progress and
        // empties every step, Done included.
        for mark in COACH_MARKS {
            state.mark_seen(mark.id);
        }
        assert_eq!(
            onboarding_coach_progress(&state),
            (COACH_MARKS.len(), COACH_MARKS.len())
        );
        for step in ONBOARDING_STEPS.iter() {
            assert_eq!(
                next_unseen_coach_mark(&state, *step),
                None,
                "step {}",
                step.id()
            );
            assert!(
                unseen_coach_marks(&state, *step).is_empty(),
                "step {}",
                step.id()
            );
        }
    }

    // -- Coach-mark overlay (T1746) ------------------------------------

    fn t1746_rect(x: f32, y: f32, w: f32, h: f32) -> egui::Rect {
        egui::Rect::from_min_size(egui::Pos2::new(x, y), egui::vec2(w, h))
    }

    #[test]
    fn t1746_coach_tooltip_rect_below_flip_and_clamp_table() {
        // Screen 800x600 at the origin: inner rect (8,8)-(792,592),
        // gap 8, tooltip 200x100 unless stated.
        let screen = t1746_rect(0.0, 0.0, 800.0, 600.0);
        let tip = egui::vec2(200.0, 100.0);
        let cases: &[(egui::Rect, egui::Vec2, egui::Rect, &str)] = &[
            // Below the anchor, left-aligned: y = 140 + 8.
            (
                t1746_rect(100.0, 100.0, 100.0, 40.0),
                tip,
                t1746_rect(100.0, 148.0, 200.0, 100.0),
                "below",
            ),
            // Below would end at 548 + 100 = 648 > 592: flip above,
            // y = 500 - 8 - 100.
            (
                t1746_rect(100.0, 500.0, 100.0, 40.0),
                tip,
                t1746_rect(100.0, 392.0, 200.0, 100.0),
                "flip above",
            ),
            // Right-edge anchor: x clamped to 792 - 200.
            (
                t1746_rect(700.0, 100.0, 80.0, 40.0),
                tip,
                t1746_rect(592.0, 148.0, 200.0, 100.0),
                "clamp right",
            ),
            // Partly off-screen left: x clamped to the 8px margin.
            (
                t1746_rect(-50.0, 100.0, 100.0, 40.0),
                tip,
                t1746_rect(8.0, 148.0, 200.0, 100.0),
                "clamp left",
            ),
            // Exact fit at the inner bottom (484 + 8 + 100 = 592)
            // stays below instead of flipping.
            (
                t1746_rect(100.0, 444.0, 100.0, 40.0),
                tip,
                t1746_rect(100.0, 492.0, 200.0, 100.0),
                "exact-fit boundary",
            ),
            // Neither side fits a 500px-tall tooltip: fall back to
            // the below y (408) clamped to 592 - 500 = 92.
            (
                t1746_rect(100.0, 200.0, 100.0, 200.0),
                egui::vec2(200.0, 500.0),
                t1746_rect(100.0, 92.0, 200.0, 500.0),
                "neither-side-fits fallback",
            ),
            // Negative / zero extents sanitize to a 0x0 tooltip,
            // still positioned below the anchor.
            (
                t1746_rect(100.0, 100.0, 100.0, 40.0),
                egui::vec2(-10.0, 0.0),
                t1746_rect(100.0, 148.0, 0.0, 0.0),
                "degenerate size",
            ),
        ];
        for (anchor, size, expected, label) in cases {
            assert_eq!(
                coach_tooltip_rect(*anchor, *size, screen),
                *expected,
                "{label}"
            );
        }

        // Non-zero screen origin: margins are relative to it.
        let offset_screen = t1746_rect(1000.0, 500.0, 800.0, 600.0);
        assert_eq!(
            coach_tooltip_rect(t1746_rect(1100.0, 600.0, 100.0, 40.0), tip, offset_screen),
            t1746_rect(1100.0, 648.0, 200.0, 100.0),
            "offset screen"
        );
    }

    #[test]
    fn t1746_coach_tooltip_rect_tiny_screen_pins_to_inner_min() {
        // 40x30 screen: margin clamps to (8, 8) per axis, inner
        // (8,8)-(32,22). A 200x100 tooltip fits neither below nor
        // above, so it pins to the inner min with size preserved.
        let tip = egui::vec2(200.0, 100.0);
        assert_eq!(
            coach_tooltip_rect(
                t1746_rect(10.0, 10.0, 10.0, 10.0),
                tip,
                t1746_rect(0.0, 0.0, 40.0, 30.0)
            ),
            t1746_rect(8.0, 8.0, 200.0, 100.0)
        );
        // 10x10 screen: margin clamps to half the axis (5, 5),
        // inner collapses to the point (5, 5).
        assert_eq!(
            coach_tooltip_rect(
                t1746_rect(2.0, 2.0, 2.0, 2.0),
                tip,
                t1746_rect(0.0, 0.0, 10.0, 10.0)
            ),
            t1746_rect(5.0, 5.0, 200.0, 100.0)
        );
        // Centered (anchor None) placement on the 800x600 screen.
        assert_eq!(
            coach_centered_tooltip_rect(tip, t1746_rect(0.0, 0.0, 800.0, 600.0)),
            t1746_rect(300.0, 250.0, 200.0, 100.0),
            "centered"
        );
    }

    #[test]
    fn t1746_coach_primary_action_finish_only_on_last_mark() {
        assert_eq!(coach_primary_action((1, 11)), CoachOverlayAction::Next);
        assert_eq!(coach_primary_action((10, 11)), CoachOverlayAction::Next);
        assert_eq!(coach_primary_action((11, 11)), CoachOverlayAction::Finish);
        // Degenerate progress is never "last".
        assert_eq!(coach_primary_action((0, 0)), CoachOverlayAction::Next);
        assert_eq!(coach_primary_action((1, 0)), CoachOverlayAction::Next);
    }

    #[test]
    fn t1746_coach_mark_overlay_render_smoke_anchored_and_centered() {
        // Headless smoke (the `ctx.run` pattern in templates.rs /
        // app.rs tests): no input events, so no button is clicked
        // and the action must stay None, with no panic either way.
        let ctx = egui::Context::default();
        let mark = coach_mark_by_id("timeline_intro").expect("catalog mark");
        let screen = t1746_rect(0.0, 0.0, 800.0, 600.0);
        let raw = |screen: egui::Rect| egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };

        // Anchored, explicit screen rect.
        let mut action = CoachOverlayAction::Finish; // sentinel
        let anchor = t1746_rect(100.0, 100.0, 100.0, 40.0);
        let _ = ctx.run(raw(screen), |ctx| {
            action = render_coach_mark_overlay(ctx, mark, Some(anchor), screen, (2, 11));
        });
        assert_eq!(action, CoachOverlayAction::None, "no click, no action");

        // Unanchored (screen centre), explicit screen rect.
        let mut action = CoachOverlayAction::Next; // sentinel
        let _ = ctx.run(raw(screen), |ctx| {
            action = render_coach_mark_overlay(ctx, mark, None, screen, (1, 11));
        });
        assert_eq!(action, CoachOverlayAction::None);

        // `show_coach_mark` derives the screen rect from ctx:
        // anchored and centred both render without a click.
        let mut action = CoachOverlayAction::Dismiss; // sentinel
        let _ = ctx.run(raw(screen), |ctx| {
            action = show_coach_mark(ctx, mark, Some(anchor), (11, 11));
        });
        assert_eq!(action, CoachOverlayAction::None);

        let mut action = CoachOverlayAction::Finish; // sentinel
        let _ = ctx.run(raw(screen), |ctx| {
            action = show_coach_mark(ctx, mark, None, (1, 11));
        });
        assert_eq!(action, CoachOverlayAction::None);
    }

    // -- Personas (T1846) ------------------------------------------

    #[test]
    fn t1846_persona_catalog_matches_web_personas_unique_and_lookup() {
        // Web evidence (verified read-only): `OnboardingPersona =`
        // `"pro" | "ai" | "learn" | "agent"`
        // (`apps/web/src/stores/onboarding-store.ts:17`, canonical
        // `PERSONAS` list at `:75`); PathBand tiles `ai`/`learn`/`pro`
        // with titles/bodies at `PathBand.tsx:29-48`, and `agent` is
        // the footer "Connect an agent" entry (`PathBand.tsx:213,219`),
        // not a tile. No native-invented personas.
        assert_eq!(ONBOARDING_PERSONAS.len(), 4);
        let ids: Vec<&str> = ONBOARDING_PERSONAS.iter().map(|p| p.id).collect();
        assert_eq!(ids, vec!["ai", "learn", "pro", "agent"]);
        assert_eq!(persona_catalog(), ONBOARDING_PERSONAS);

        let labels: Vec<&str> = ONBOARDING_PERSONAS.iter().map(|p| p.label).collect();
        assert_eq!(
            labels,
            vec![
                "Edit with AI",
                "Learn to edit",
                "I already edit",
                "Connect an agent"
            ]
        );
        let blurbs: Vec<&str> = ONBOARDING_PERSONAS.iter().map(|p| p.blurb).collect();
        assert_eq!(
            blurbs,
            vec![
                "Describe the video you want. The AI cuts, trims and titles. Undo any step.",
                "Six short, hands-on lessons on a real project. About 10 minutes.",
                "Premiere, Resolve or Final Cut? Keys, import, your layout.",
                "Using Claude Code, Cursor or another agent?",
            ]
        );

        let mut unique: Vec<&str> = Vec::new();
        for persona in ONBOARDING_PERSONAS {
            assert!(!persona.id.is_empty());
            assert!(!persona.label.is_empty(), "{}", persona.id);
            assert!(!persona.blurb.is_empty(), "{}", persona.id);
            assert!(!unique.contains(&persona.id), "duplicate id {}", persona.id);
            unique.push(persona.id);
            assert_eq!(persona_by_id(persona.id), Some(persona));
        }
        // Unknown / invented / wrongly-cased ids are not found.
        assert_eq!(persona_by_id("creator"), None);
        assert_eq!(persona_by_id(""), None);
        assert_eq!(persona_by_id("   "), None);
        assert_eq!(persona_by_id("PRO"), None);
        assert_eq!(persona_by_id("pro").map(|p| p.label), Some("I already edit"));
    }

    #[test]
    fn t1846_set_persona_known_trimmed_unknown_clears_and_reset_clears() {
        let mut state = OnboardingState::new();
        assert_eq!(state.persona, None);

        assert!(state.set_persona("ai"));
        assert_eq!(state.persona.as_deref(), Some("ai"));
        assert_eq!(state.current(), Welcome);

        // Surrounding whitespace trimmed; canonical id stored.
        assert!(state.set_persona("  learn  "));
        assert_eq!(state.persona.as_deref(), Some("learn"));

        // Unknown / empty / wrongly-cased ids clear to None.
        assert!(!state.set_persona("bogus"));
        assert_eq!(state.persona, None);
        assert!(state.set_persona("pro"));
        assert!(!state.set_persona(""));
        assert_eq!(state.persona, None);
        assert!(!state.set_persona("   "));
        assert!(!state.set_persona("PRO"));
        assert_eq!(state.persona, None);

        // reset() clears persona (rebuilt via new()).
        assert!(state.set_persona("agent"));
        state.reset();
        assert_eq!(state.persona, None);
        assert_eq!(state.current(), Welcome);
    }

    #[test]
    fn t1846_persona_sanitize_unknown_to_none_known_kept_idempotent() {
        // Direct assignment bypasses set_persona/deserialize:
        // sanitized() (and sanitize_loaded_state) re-validate.
        let mut dirty = OnboardingState::new();
        dirty.persona = Some("bogus".to_string());
        assert_eq!(dirty.clone().sanitized().persona, None);

        let mut dirty = OnboardingState::new();
        dirty.persona = Some("  pro  ".to_string());
        let cleaned = dirty.clone().sanitized();
        assert_eq!(cleaned.persona.as_deref(), Some("pro"));
        assert_eq!(cleaned.clone().sanitized(), cleaned);
        assert_eq!(sanitize_loaded_state(&dirty).persona.as_deref(), Some("pro"));
        // Input untouched.
        assert_eq!(dirty.persona.as_deref(), Some("  pro  "));

        // Struct-literal path (same shape as the other literals).
        let literal = OnboardingState {
            current: Format,
            completed: vec![Welcome],
            skip_on_startup: false,
            skipped: false,
            seen_coach_marks: Vec::new(),
            persona: Some("creator".to_string()),
        };
        assert_eq!(literal.clone().sanitized().persona, None);

        // Valid persona passes through unchanged (whole state).
        let mut valid = OnboardingState::new();
        assert!(valid.set_persona("learn"));
        assert_eq!(valid.clone().sanitized(), valid);
        assert_eq!(sanitize_loaded_state(&valid), valid);
    }

    #[test]
    fn t1846_persona_serde_legacy_absent_unknown_to_none_and_roundtrip() {
        // Legacy JSON (pre-T1846, incl. settings.rs embedding)
        // without the field loads as None.
        assert_eq!(
            state_from_json("{}").expect("empty parses").persona,
            None
        );
        assert_eq!(
            state_from_json("{}").expect("empty parses"),
            OnboardingState::new()
        );
        let legacy =
            state_from_json(r#"{"current":"Templates","completed":["Welcome"]}"#)
                .expect("legacy parses");
        assert_eq!(legacy.persona, None);

        // Unknown persona ids sanitize to None (not a serde
        // error, unlike unknown step names); null loads as None.
        assert_eq!(
            state_from_json(r#"{"persona":"bogus"}"#)
                .expect("parses")
                .persona,
            None
        );
        assert_eq!(
            state_from_json(r#"{"persona":"creator"}"#)
                .expect("parses")
                .persona,
            None
        );
        assert_eq!(
            state_from_json(r#"{"persona":null}"#)
                .expect("parses")
                .persona,
            None
        );
        let direct: OnboardingState =
            serde_json::from_str(r#"{"persona":"bogus"}"#).expect("parses");
        assert_eq!(direct.persona, None);

        // Known ids survive serde (settings.rs path), trimmed.
        let direct: OnboardingState =
            serde_json::from_str(r#"{"persona":"  ai  "}"#).expect("parses");
        assert_eq!(direct.persona.as_deref(), Some("ai"));

        // Round-trip preserves a chosen persona.
        let mut state = OnboardingState::new();
        assert!(state.set_persona("learn"));
        state.advance();
        let json = state_to_json(&state);
        assert!(json.contains("\"persona\": \"learn\""), "json: {json}");
        assert_eq!(state_from_json(&json).expect("round-trips"), state);
        let direct_json = serde_json::to_string(&state).expect("serializes");
        assert!(
            direct_json.contains("\"persona\":\"learn\""),
            "json: {direct_json}"
        );
        let back: OnboardingState =
            serde_json::from_str(&direct_json).expect("parses back");
        assert_eq!(back, state);
    }
}
