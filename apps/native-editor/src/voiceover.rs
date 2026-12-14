//! Voiceover panel state machine (T562): record / stop / cancel / reset
//! lifecycle for one narration take, a microphone level meter driven by
//! an injected sampler function, the input-device name, and the egui
//! panel rendering all of it.
//!
//! Pure core: [`transition`] is a pure function
//! `VoiceoverState x VoiceoverEvent -> VoiceoverState`. It touches no
//! device, clock, or filesystem, so every transition (including the
//! invalid ones, which are ignored) is unit-tested below without any
//! audio hardware. [`VoiceoverPanelState`] is the thin mutable holder
//! the app owns; [`render_voiceover_panel`] draws it.
//!
//! ```text
//! Idle      --Record---------------------> Recording
//! Recording --Stop{path, duration_sec}--> Recorded
//! Recording --Cancel---------------------> Idle
//! Recording --Tick{dt_sec}---------------> Recording (elapsed += dt)
//! Recording --Fail{message}--------------> Error
//! Recorded  --Record---------------------> Recording (re-record)
//! Recorded  --Reset----------------------> Idle
//! Error     --Record---------------------> Recording (retry)
//! Error     --Cancel | Reset-------------> Idle
//! *         --Reset----------------------> Idle
//! ```
//!
//! Any event not listed for a state is **ignored**: the state comes back
//! unchanged (after sanitizing, see below) instead of erroring, so a
//! double-clicked Stop or a stray Tick can never corrupt a take.
//!
//! Conventions (shared with `transport.rs` / `mixer.rs`): times are
//! `f64` seconds, stored negative/non-finite times sanitize to `0.0`,
//! empty error messages fall back to [`DEFAULT_ERROR_MESSAGE`], and a
//! meter level is a linear amplitude in `0.0..=1.0`.
//!
//! # Audio capture: not wired (honest TODO)
//!
//! This module deliberately has **no capture backend and no new
//! dependency**: `Cargo.toml` is unchanged and nothing here opens a
//! microphone. Until a backend lands:
//!
//! - TODO(cpal): add the `cpal` crate, enumerate input devices into
//!   [`VoiceoverPanelState::device_name`], start an input stream on
//!   `Record`, compute a per-frame RMS/peak level for the meter sampler,
//!   write a WAV file, and on `Stop` dispatch
//!   `Stop { path, duration_sec }` with the real file (or `Fail` on a
//!   stream error). The app can notice `Idle -> Recording` by diffing
//!   the state around [`render_voiceover_panel`] (which applies the
//!   button events itself), or drive [`VoiceoverPanelState`] directly.
//! - TODO(wasapi): on Windows evaluate the WASAPI paths `cpal` builds
//!   on (and, if device picking/consent needs it, the `windows` crate
//!   WinRT microphone APIs already planned in `MIGRATION.md` §3.1/§4.9)
//!   for device enumeration and permission handling.
//! - The panel's own Stop button therefore cannot produce a file: with
//!   no [`VoiceoverPanelState::output_path`] set by an integrator it
//!   dispatches [`VoiceoverEvent::Fail`] with
//!   [`CAPTURE_NOT_WIRED_ERROR`] instead of faking a successful take.
//! - [`fake_mic_level`] is a **FAKE, UI-development-only** test signal
//!   (sine x decaying envelope), clearly marked as such; never wire it
//!   to a user-facing build as if it were a microphone.
//!
//! Wire-up in the app crate: hold a [`VoiceoverPanelState`] field and,
//! inside any panel/window, call [`render_voiceover_panel`] once per
//! frame with the level sampler for that frame (a real RMS sampler once
//! cpal lands; `fake_mic_level` while developing the UI):
//!
//! ```ignore
//! egui::SidePanel::right("voiceover_panel").show(ctx, |ui| {
//!     voiceover::render_voiceover_panel(
//!         ui,
//!         &mut self.voiceover,
//!         &|elapsed| voiceover::fake_mic_level(elapsed), // FAKE: dev only
//!     );
//! });
//! ```
//!
//! `render_voiceover_panel` advances `Recording.elapsed_sec` itself
//! (from egui's predicted frame dt) and re-samples the meter each
//! frame; [`VoiceoverPanelState::tick`] is the same step for callers
//! driving the state without rendering.

use std::path::{Path, PathBuf};

use egui::{Button, Color32, ProgressBar, TextEdit, Ui};

/// Device name shown when none was chosen yet / the stored name is blank.
pub const DEFAULT_DEVICE_NAME: &str = "Default microphone";
/// Error message used when a failure arrives with an empty message.
pub const DEFAULT_ERROR_MESSAGE: &str = "Recording failed";
/// Error when a `Stop` result carries no usable duration at all.
pub const EMPTY_TAKE_ERROR: &str = "Recording is empty - nothing was captured";
/// Error when a `Stop` result carries no output path.
pub const NO_OUTPUT_PATH_ERROR: &str = "Recording finished without an output file";
/// Error dispatched by the panel's Stop button while no capture backend
/// exists (see the module-level cpal/WASAPI TODO). Honest placeholder,
/// mirroring `export_queue::FRAME_PROVIDER_NOT_WIRED_ERROR`: a clear
/// "not wired yet" instead of a fake successful take.
pub const CAPTURE_NOT_WIRED_ERROR: &str =
    "Audio capture is not wired yet (TODO: cpal/WASAPI) - stopping did not save a recording";
/// Exponential decay rate of the FAKE development meter signal, per
/// second (see [`fake_mic_level`]).
pub const FAKE_MIC_DECAY_PER_SEC: f64 = 0.25;

fn sanitize_seconds(sec: f64) -> f64 {
    if sec.is_finite() && sec > 0.0 {
        sec
    } else {
        0.0
    }
}

fn sanitize_message(message: &str) -> String {
    if message.trim().is_empty() {
        DEFAULT_ERROR_MESSAGE.to_string()
    } else {
        message.to_string()
    }
}

/// Clamp a raw meter sample into `0.0..=1.0` (non-finite becomes `0.0`).
pub fn sanitize_mic_level(level: f32) -> f32 {
    if level.is_finite() {
        level.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// Format a duration as `m:ss.cc` (e.g. `75.25` -> `"1:15.25"`).
/// Invalid input sanitizes to `"0:00.00"`.
pub fn format_duration(duration_sec: f64) -> String {
    let sec = sanitize_seconds(duration_sec);
    let mins = (sec / 60.0).floor();
    let rem = sec - mins * 60.0;
    format!("{}:{:05.2}", mins as u64, rem)
}

// ---------------------------------------------------------------------------
// State + events + pure transitions
// ---------------------------------------------------------------------------

/// Lifecycle of one voiceover take. Direct construction with dirty
/// values (negative/NaN times, blank message) is tolerated:
/// [`transition`] and [`VoiceoverState::sanitized`] clean it first.
#[derive(Debug, Clone, PartialEq)]
pub enum VoiceoverState {
    /// No take in progress, none recorded.
    Idle,
    /// Capturing now; `elapsed_sec` is seconds since Record (starts 0).
    Recording {
        /// Seconds recorded so far (`>= 0` after sanitizing).
        elapsed_sec: f64,
    },
    /// A finished take waiting to be placed/discarded.
    Recorded {
        /// File the capture backend wrote.
        path: PathBuf,
        /// Take length in seconds.
        duration_sec: f64,
    },
    /// Something failed (device error, empty take, no backend); the
    /// message is display-ready.
    Error {
        /// Human-readable failure description.
        message: String,
    },
}

impl Default for VoiceoverState {
    fn default() -> Self {
        Self::Idle
    }
}

impl VoiceoverState {
    /// Clean copy: times sanitized to `>= 0`, blank error message
    /// replaced with [`DEFAULT_ERROR_MESSAGE`].
    pub fn sanitized(&self) -> Self {
        match self {
            Self::Idle => Self::Idle,
            Self::Recording { elapsed_sec } => Self::Recording {
                elapsed_sec: sanitize_seconds(*elapsed_sec),
            },
            Self::Recorded {
                path,
                duration_sec,
            } => Self::Recorded {
                path: path.clone(),
                duration_sec: sanitize_seconds(*duration_sec),
            },
            Self::Error { message } => Self::Error {
                message: sanitize_message(message),
            },
        }
    }

    pub fn is_idle(&self) -> bool {
        matches!(self, Self::Idle)
    }

    pub fn is_recording(&self) -> bool {
        matches!(self, Self::Recording { .. })
    }

    pub fn is_recorded(&self) -> bool {
        matches!(self, Self::Recorded { .. })
    }

    pub fn is_error(&self) -> bool {
        matches!(self, Self::Error { .. })
    }

    /// Elapsed seconds when recording, else `None`.
    pub fn recording_elapsed_sec(&self) -> Option<f64> {
        match self {
            Self::Recording { elapsed_sec } => Some(sanitize_seconds(*elapsed_sec)),
            _ => None,
        }
    }

    /// Recorded file path, when a take is finished.
    pub fn recorded_path(&self) -> Option<&Path> {
        match self {
            Self::Recorded { path, .. } => Some(path),
            _ => None,
        }
    }

    /// Recorded take length in seconds, when a take is finished.
    pub fn recorded_duration_sec(&self) -> Option<f64> {
        match self {
            Self::Recorded { duration_sec, .. } => Some(sanitize_seconds(*duration_sec)),
            _ => None,
        }
    }

    /// Failure message, when in the error state.
    pub fn error_message(&self) -> Option<&str> {
        match self {
            Self::Error { message } => Some(message),
            _ => None,
        }
    }

    /// Apply `event` purely (see [`transition`]); `self` is not mutated.
    pub fn apply(&self, event: &VoiceoverEvent) -> Self {
        transition(self.clone(), event.clone())
    }
}

/// Events driving [`VoiceoverState`]. `Record` / `Stop` / `Cancel` /
/// `Reset` are the panel buttons; `Tick` advances the recording clock
/// and `Fail` reports a capture-backend failure (both needed for the
/// `Recording { elapsed_sec }` and `Error` states to be reachable).
#[derive(Debug, Clone, PartialEq)]
pub enum VoiceoverEvent {
    /// Start (from `Idle`/`Recorded`/`Error`) or ignore (while already
    /// `Recording` -- it does not restart the take).
    Record,
    /// Finish the take: the capture backend supplies the file it wrote
    /// and its length. Only valid from `Recording`.
    Stop {
        /// Written take file; empty becomes [`NO_OUTPUT_PATH_ERROR`].
        path: PathBuf,
        /// Take length in seconds; `<= 0`/non-finite falls back to the
        /// elapsed recording time, and if that is also `0` the take is
        /// reported [`EMPTY_TAKE_ERROR`].
        duration_sec: f64,
    },
    /// Discard the in-progress take (`Recording -> Idle`) or dismiss
    /// the error (`Error -> Idle`). Ignored in `Idle`/`Recorded` (a
    /// finished take has no in-progress recording to cancel; use
    /// `Reset` to discard it).
    Cancel,
    /// Back to `Idle` from any state, discarding take/error.
    Reset,
    /// Advance the recording clock by `dt_sec` (invalid values count
    /// as `0`). Only valid from `Recording`.
    Tick {
        /// Frame delta in seconds.
        dt_sec: f64,
    },
    /// Capture failed with `message` (blank becomes
    /// [`DEFAULT_ERROR_MESSAGE`]). Valid from `Idle`/`Recording`/
    /// `Error` (replaces the message); ignored from `Recorded` so a
    /// late device error cannot destroy a finished take.
    Fail {
        /// Human-readable failure description from the backend.
        message: String,
    },
}

/// Pure state transition: apply `event` to `state` and return the next
/// state. No I/O, no clock, no globals -- same inputs, same output.
///
/// The input state is sanitized first (see
/// [`VoiceoverState::sanitized`]). Invalid transitions are ignored:
/// the (sanitized) state is returned unchanged. The full table is in
/// the module docs.
pub fn transition(state: VoiceoverState, event: VoiceoverEvent) -> VoiceoverState {
    let state = state.sanitized();
    match event {
        VoiceoverEvent::Reset => VoiceoverState::Idle,
        VoiceoverEvent::Record => match state {
            // Already recording: ignore, never restart the take.
            VoiceoverState::Recording { .. } => state,
            _ => VoiceoverState::Recording { elapsed_sec: 0.0 },
        },
        VoiceoverEvent::Cancel => match &state {
            VoiceoverState::Recording { .. } | VoiceoverState::Error { .. } => {
                VoiceoverState::Idle
            }
            _ => state,
        },
        VoiceoverEvent::Stop {
            path,
            duration_sec,
        } => match state {
            VoiceoverState::Recording { elapsed_sec } => {
                if path.as_os_str().is_empty() {
                    VoiceoverState::Error {
                        message: NO_OUTPUT_PATH_ERROR.to_string(),
                    }
                } else {
                    let duration_sec = sanitize_seconds(duration_sec);
                    let duration_sec = if duration_sec > 0.0 {
                        duration_sec
                    } else {
                        elapsed_sec
                    };
                    if duration_sec > 0.0 {
                        VoiceoverState::Recorded {
                            path,
                            duration_sec,
                        }
                    } else {
                        VoiceoverState::Error {
                            message: EMPTY_TAKE_ERROR.to_string(),
                        }
                    }
                }
            }
            other => other,
        },
        VoiceoverEvent::Tick { dt_sec } => match state {
            VoiceoverState::Recording { elapsed_sec } => VoiceoverState::Recording {
                elapsed_sec: elapsed_sec + sanitize_seconds(dt_sec),
            },
            other => other,
        },
        VoiceoverEvent::Fail { message } => match state {
            // A finished take survives a late device failure.
            VoiceoverState::Recorded { .. } => state,
            _ => VoiceoverState::Error {
                message: sanitize_message(&message),
            },
        },
    }
}

// ---------------------------------------------------------------------------
// Microphone level meter (sampler injected; fake signal for UI dev)
// ---------------------------------------------------------------------------

/// Current meter level for `state`, sampled from `sampler`.
///
/// The sampler receives the recording elapsed seconds and returns a
/// linear level. It is only called while `Recording` (a real backend's
/// RMS/peak of the live stream); in every other state the level is
/// `0.0` and the sampler is not called at all. The returned value is
/// clamped via [`sanitize_mic_level`].
pub fn mic_level_for_state(state: &VoiceoverState, sampler: &dyn Fn(f64) -> f32) -> f32 {
    match state {
        VoiceoverState::Recording { elapsed_sec } => {
            sanitize_mic_level(sampler(sanitize_seconds(*elapsed_sec)))
        }
        _ => 0.0,
    }
}

/// Silence sampler: a valid `Fn(f64) -> f32` placeholder until a real
/// capture backend supplies measured levels.
pub fn silence_mic_level(_elapsed_sec: f64) -> f32 {
    0.0
}

/// FAKE microphone level for UI development only -- NOT a real device.
///
/// Deterministic sine-with-decay test signal:
/// `(0.6 + 0.4 * sin(2*pi*1.3*t)) * exp(-t * FAKE_MIC_DECAY_PER_SEC)`,
/// clamped to `0.0..=1.0`. It bobs like speech for the first seconds
/// and decays toward silence, which makes meter animation obvious in
/// screenshots/dev builds. Negative or non-finite `elapsed_sec` counts
/// as `0`. Delete/replace with the cpal RMS sampler when capture lands.
pub fn fake_mic_level(elapsed_sec: f64) -> f32 {
    let t = sanitize_seconds(elapsed_sec);
    let oscillation = 0.6 + 0.4 * (std::f64::consts::TAU * 1.3 * t).sin();
    let envelope = (-FAKE_MIC_DECAY_PER_SEC * t).exp();
    sanitize_mic_level((oscillation * envelope) as f32)
}

// ---------------------------------------------------------------------------
// Panel state (mutable holder the app owns)
// ---------------------------------------------------------------------------

/// Everything the voiceover panel shows/edits: the take lifecycle
/// [`VoiceoverState`], the input-device name, the last sampled meter
/// level, and where the next/current take file belongs.
#[derive(Debug, Clone, PartialEq)]
pub struct VoiceoverPanelState {
    /// Take lifecycle state (see [`transition`]).
    pub state: VoiceoverState,
    /// Input device name. Blank/whitespace means "system default"
    /// (see [`Self::effective_device_name`]). A future capture backend
    /// populates this from device enumeration (TODO: cpal/WASAPI).
    pub device_name: String,
    /// Last meter sample in `0.0..=1.0`; refreshed by [`Self::tick`]
    /// and by the panel renderer, `0.0` whenever not recording.
    pub mic_level: f32,
    /// Destination file for the current/next take, set by the
    /// integrator (e.g. a generated name in the project media folder).
    /// The panel's Stop button uses it; `None` means no backend has
    /// claimed the take (see [`CAPTURE_NOT_WIRED_ERROR`]). Callers
    /// driving a real backend can ignore this field and dispatch
    /// [`VoiceoverEvent::Stop`] with the actual written path instead.
    pub output_path: Option<PathBuf>,
}

impl Default for VoiceoverPanelState {
    fn default() -> Self {
        Self {
            state: VoiceoverState::Idle,
            device_name: DEFAULT_DEVICE_NAME.to_string(),
            mic_level: 0.0,
            output_path: None,
        }
    }
}

impl VoiceoverPanelState {
    /// Idle panel for the named device (trimmed; blank becomes
    /// [`DEFAULT_DEVICE_NAME`]).
    pub fn new(device_name: impl Into<String>) -> Self {
        let mut panel = Self::default();
        panel.set_device_name(device_name);
        panel
    }

    /// Set the output file for the current/next take (see the field docs).
    pub fn set_output_path(&mut self, output_path: Option<PathBuf>) {
        self.output_path = output_path;
    }

    /// Set the input-device name (trimmed; blank becomes
    /// [`DEFAULT_DEVICE_NAME`]).
    pub fn set_device_name(&mut self, device_name: impl Into<String>) {
        let name = device_name.into();
        self.device_name = if name.trim().is_empty() {
            DEFAULT_DEVICE_NAME.to_string()
        } else {
            name.trim().to_string()
        };
    }

    /// The stored device name trimmed, or [`DEFAULT_DEVICE_NAME`] when
    /// the field holds only whitespace (e.g. mid-typing in the panel).
    pub fn effective_device_name(&self) -> &str {
        if self.device_name.trim().is_empty() {
            DEFAULT_DEVICE_NAME
        } else {
            self.device_name.trim()
        }
    }

    /// Re-sanitize in place: state cleaned (see
    /// [`VoiceoverState::sanitized`]) and meter level clamped. The
    /// device name is left alone so typing is never fought mid-edit;
    /// use [`Self::effective_device_name`] for display/backend use.
    pub fn sanitize(&mut self) {
        self.state = self.state.sanitized();
        self.mic_level = sanitize_mic_level(self.mic_level);
    }

    /// Apply one event via the pure [`transition`] reducer. The meter
    /// level is cleared whenever the result is not `Recording`.
    pub fn apply(&mut self, event: VoiceoverEvent) {
        self.state = transition(std::mem::take(&mut self.state), event);
        if !self.state.is_recording() {
            self.mic_level = 0.0;
        }
    }

    /// `Record` event (see [`VoiceoverEvent::Record`]).
    pub fn record(&mut self) {
        self.apply(VoiceoverEvent::Record);
    }

    /// `Stop` event with the backend's written file (see
    /// [`VoiceoverEvent::Stop`]).
    pub fn stop(&mut self, path: impl Into<PathBuf>, duration_sec: f64) {
        self.apply(VoiceoverEvent::Stop {
            path: path.into(),
            duration_sec,
        });
    }

    /// `Cancel` event (see [`VoiceoverEvent::Cancel`]).
    pub fn cancel(&mut self) {
        self.apply(VoiceoverEvent::Cancel);
    }

    /// `Reset` event: back to `Idle` from any state.
    pub fn reset(&mut self) {
        self.apply(VoiceoverEvent::Reset);
    }

    /// `Fail` event (see [`VoiceoverEvent::Fail`]).
    pub fn fail(&mut self, message: impl Into<String>) {
        self.apply(VoiceoverEvent::Fail {
            message: message.into(),
        });
    }

    /// Advance the recording clock by `dt_sec` and refresh the meter
    /// level from `sampler` (see [`mic_level_for_state`]). Outside
    /// `Recording` this only forces the level to `0.0`. The panel
    /// renderer calls this internally each frame; headless drivers
    /// call it directly.
    pub fn tick(&mut self, dt_sec: f64, sampler: &dyn Fn(f64) -> f32) {
        self.apply(VoiceoverEvent::Tick { dt_sec });
        self.mic_level = mic_level_for_state(&self.state, sampler);
    }

    pub fn is_recording(&self) -> bool {
        self.state.is_recording()
    }

    pub fn is_recorded(&self) -> bool {
        self.state.is_recorded()
    }

    pub fn is_error(&self) -> bool {
        self.state.is_error()
    }
}

// ---------------------------------------------------------------------------
// Panel rendering
// ---------------------------------------------------------------------------

/// Render the voiceover panel into an existing `ui`.
///
/// Per frame this advances the recording clock (egui predicted dt),
/// re-samples the meter through `mic_level_sampler` (called with the
/// recording elapsed seconds, only while recording), shows the device
/// name in an editable field, and offers Record / Stop / Cancel /
/// Reset buttons enabled per state. Button clicks are applied through
/// the pure [`transition`] reducer immediately.
///
/// Stop uses [`VoiceoverPanelState::output_path`] as the take file; if
/// it is unset the click dispatches `Fail` with
/// [`CAPTURE_NOT_WIRED_ERROR`] -- no capture backend exists yet (TODO:
/// cpal/WASAPI, see the module docs), and this panel does not fake a
/// saved recording. A real backend integration should stop the stream
/// itself and dispatch `Stop { path, duration_sec }` via
/// [`VoiceoverPanelState::stop`] / [`VoiceoverPanelState::apply`].
pub fn render_voiceover_panel(
    ui: &mut Ui,
    state: &mut VoiceoverPanelState,
    mic_level_sampler: &dyn Fn(f64) -> f32,
) {
    state.sanitize();

    // Advance the clock + meter for this frame (no-ops unless recording,
    // apart from forcing the level to 0).
    let dt_sec = ui.ctx().input(|input| input.predicted_dt) as f64;
    state.tick(dt_sec, mic_level_sampler);

    let recording = state.is_recording();
    let recorded = state.is_recorded();
    let errored = state.is_error();

    ui.heading("Voiceover");
    ui.separator();

    // Device name (not editable mid-take: the backend would be using it).
    ui.horizontal(|ui| {
        ui.label("Microphone:")
            .on_hover_text("Input device name (TODO: populated by cpal/WASAPI enumeration)");
        ui.add_enabled(
            !recording,
            TextEdit::singleline(&mut state.device_name).desired_width(180.0),
        );
    });

    // Meter (sampler already applied by tick above).
    let level = sanitize_mic_level(state.mic_level);
    ui.horizontal(|ui| {
        ui.label("Mic level");
        // egui 0.29.1 `ProgressBar::new` defaults to `text: None` (no
        // in-bar percentage); its 0-arg `show_percentage()` would
        // *enable* an in-bar "NN%", so it is deliberately not called.
        // The adjacent label below already shows the level percent.
        ui.add(ProgressBar::new(level).desired_width(180.0));
        ui.label(format!("{:.0}%", level * 100.0));
    });

    // Status line per state.
    match &state.state {
        VoiceoverState::Idle => {
            ui.label("No recording yet");
        }
        VoiceoverState::Recording { elapsed_sec } => {
            ui.label(format!("Recording {}", format_duration(*elapsed_sec)));
        }
        VoiceoverState::Recorded {
            path,
            duration_sec,
        } => {
            ui.label(format!(
                "Recorded {} ({})",
                path.display(),
                format_duration(*duration_sec)
            ));
        }
        VoiceoverState::Error { message } => {
            ui.colored_label(Color32::RED, message.clone());
        }
    }

    // Buttons, enabled per state; collect clicks first so applying one
    // cannot change another button's enabled state within the frame.
    let mut record_clicked = false;
    let mut stop_clicked = false;
    let mut cancel_clicked = false;
    let mut reset_clicked = false;
    ui.horizontal(|ui| {
        record_clicked = ui
            .add_enabled(!recording, Button::new("Record"))
            .clicked();
        stop_clicked = ui.add_enabled(recording, Button::new("Stop")).clicked();
        cancel_clicked = ui
            .add_enabled(recording || errored, Button::new("Cancel"))
            .clicked();
        reset_clicked = ui
            .add_enabled(recorded || errored, Button::new("Reset"))
            .clicked();
    });

    // Snapshot the take destination/elapsed before mutating `state`.
    let take_path = state.output_path.clone();
    let elapsed_sec = state.state.recording_elapsed_sec();
    if stop_clicked {
        match (take_path, elapsed_sec) {
            (Some(path), Some(elapsed_sec)) if !path.as_os_str().is_empty() => {
                state.stop(path, elapsed_sec);
            }
            _ => state.fail(CAPTURE_NOT_WIRED_ERROR),
        }
    } else if cancel_clicked {
        state.cancel();
    } else if record_clicked {
        state.record();
    } else if reset_clicked {
        state.reset();
    }

    state.sanitize();
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn recording(elapsed_sec: f64) -> VoiceoverState {
        VoiceoverState::Recording { elapsed_sec }
    }

    fn recorded(path: &str, duration_sec: f64) -> VoiceoverState {
        VoiceoverState::Recorded {
            path: PathBuf::from(path),
            duration_sec,
        }
    }

    fn error(message: &str) -> VoiceoverState {
        VoiceoverState::Error {
            message: message.to_string(),
        }
    }

    fn stop(path: &str, duration_sec: f64) -> VoiceoverEvent {
        VoiceoverEvent::Stop {
            path: PathBuf::from(path),
            duration_sec,
        }
    }

    // --- Record / re-record / retry -------------------------------------

    #[test]
    fn record_from_idle_and_recorded_and_error_starts_at_zero() {
        for from in [
            VoiceoverState::Idle,
            recorded("take.wav", 3.0),
            error("boom"),
        ] {
            assert_eq!(
                transition(from.clone(), VoiceoverEvent::Record),
                recording(0.0),
                "from {from:?}"
            );
        }
    }

    #[test]
    fn record_while_recording_is_ignored_not_restarted() {
        assert_eq!(
            transition(recording(12.5), VoiceoverEvent::Record),
            recording(12.5),
            "double Record keeps the running take and its elapsed time"
        );
    }

    // --- Stop ------------------------------------------------------------

    #[test]
    fn stop_from_recording_yields_recorded_take() {
        assert_eq!(
            transition(recording(4.0), stop("take.wav", 4.25)),
            recorded("take.wav", 4.25),
            "backend-reported duration wins"
        );
        // Invalid reported duration falls back to the elapsed clock.
        for bad in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            assert_eq!(
                transition(recording(2.5), stop("take.wav", bad)),
                recorded("take.wav", 2.5),
                "duration {bad} falls back to elapsed"
            );
        }
    }

    #[test]
    fn stop_with_empty_path_or_empty_take_is_an_error() {
        assert_eq!(
            transition(recording(2.0), stop("", 2.0)),
            error(NO_OUTPUT_PATH_ERROR)
        );
        assert_eq!(
            transition(recording(0.0), stop("take.wav", 0.0)),
            error(EMPTY_TAKE_ERROR),
            "zero-length take with no elapsed time is not a recording"
        );
    }

    #[test]
    fn stop_is_ignored_when_not_recording() {
        for from in [
            VoiceoverState::Idle,
            recorded("old.wav", 1.0),
            error("boom"),
        ] {
            assert_eq!(
                transition(from.clone(), stop("take.wav", 2.0)),
                from,
                "Stop from {from:?} must not invent or overwrite a take"
            );
        }
    }

    // --- Cancel / Reset ----------------------------------------------------

    #[test]
    fn cancel_discards_recording_and_dismisses_error_only() {
        assert_eq!(
            transition(recording(9.0), VoiceoverEvent::Cancel),
            VoiceoverState::Idle
        );
        assert_eq!(
            transition(error("boom"), VoiceoverEvent::Cancel),
            VoiceoverState::Idle
        );
        for from in [VoiceoverState::Idle, recorded("take.wav", 1.0)] {
            assert_eq!(transition(from.clone(), VoiceoverEvent::Cancel), from);
        }
    }

    #[test]
    fn reset_goes_to_idle_from_every_state() {
        for from in [
            VoiceoverState::Idle,
            recording(3.0),
            recorded("take.wav", 3.0),
            error("boom"),
        ] {
            assert_eq!(transition(from, VoiceoverEvent::Reset), VoiceoverState::Idle);
        }
    }

    // --- Tick ----------------------------------------------------------------

    #[test]
    fn tick_advances_elapsed_only_while_recording() {
        assert_eq!(
            transition(recording(1.5), VoiceoverEvent::Tick { dt_sec: 0.25 }),
            recording(1.75)
        );
        for bad in [0.0, -2.0, f64::NAN, f64::INFINITY] {
            assert_eq!(
                transition(recording(1.5), VoiceoverEvent::Tick { dt_sec: bad }),
                recording(1.5),
                "dt {bad} is ignored"
            );
        }
        for from in [
            VoiceoverState::Idle,
            recorded("take.wav", 1.0),
            error("boom"),
        ] {
            assert_eq!(
                transition(from.clone(), VoiceoverEvent::Tick { dt_sec: 5.0 }),
                from,
                "Tick from {from:?}"
            );
        }
    }

    // --- Fail ------------------------------------------------------------------

    #[test]
    fn fail_enters_error_except_from_recorded() {
        assert_eq!(
            transition(
                VoiceoverState::Idle,
                VoiceoverEvent::Fail {
                    message: "no mic".to_string()
                }
            ),
            error("no mic")
        );
        assert_eq!(
            transition(
                recording(1.0),
                VoiceoverEvent::Fail {
                    message: "device unplugged".to_string()
                }
            ),
            error("device unplugged")
        );
        assert_eq!(
            transition(
                error("old"),
                VoiceoverEvent::Fail {
                    message: "new".to_string()
                }
            ),
            error("new"),
            "a fresh failure replaces the message"
        );
        // A finished take is never destroyed by a late failure.
        assert_eq!(
            transition(
                recorded("take.wav", 2.0),
                VoiceoverEvent::Fail {
                    message: "late".to_string()
                }
            ),
            recorded("take.wav", 2.0)
        );
        // Blank messages get the default.
        assert_eq!(
            transition(
                VoiceoverState::Idle,
                VoiceoverEvent::Fail {
                    message: "  ".to_string()
                }
            ),
            error(DEFAULT_ERROR_MESSAGE)
        );
    }

    // --- Sanitizing dirty states ---------------------------------------------

    #[test]
    fn transition_sanitizes_dirty_input_state() {
        assert_eq!(
            transition(recording(f64::NAN), VoiceoverEvent::Tick { dt_sec: 1.0 }),
            recording(1.0)
        );
        assert_eq!(
            transition(recording(-5.0), VoiceoverEvent::Record),
            recording(0.0),
            "already-recording keeps sanitized elapsed, not -5"
        );
        assert_eq!(
            error(" ").sanitized(),
            error(DEFAULT_ERROR_MESSAGE)
        );
        assert_eq!(
            recorded("take.wav", f64::INFINITY).sanitized(),
            recorded("take.wav", 0.0)
        );
    }

    #[test]
    fn state_helpers_report_payloads() {
        assert!(VoiceoverState::Idle.is_idle());
        assert!(recording(1.0).is_recording());
        assert!(recorded("t.wav", 2.0).is_recorded());
        assert!(error("x").is_error());
        assert_eq!(recording(1.25).recording_elapsed_sec(), Some(1.25));
        assert_eq!(VoiceoverState::Idle.recording_elapsed_sec(), None);
        let done = recorded("t.wav", 2.5);
        assert_eq!(done.recorded_path(), Some(Path::new("t.wav")));
        assert_eq!(done.recorded_duration_sec(), Some(2.5));
        assert_eq!(error("x").error_message(), Some("x"));
        assert_eq!(VoiceoverState::Idle.error_message(), None);
    }

    // --- Meter / sampler -------------------------------------------------------

    #[test]
    fn mic_level_samples_only_while_recording_and_clamps() {
        let calls = Cell::new(0u32);
        let last_elapsed = Cell::new(-1.0f64);
        let sampler = |elapsed: f64| {
            calls.set(calls.get() + 1);
            last_elapsed.set(elapsed);
            0.75
        };
        assert_eq!(mic_level_for_state(&recording(2.0), &sampler), 0.75);
        assert_eq!(last_elapsed.get(), 2.0, "sampler receives the elapsed time");
        assert_eq!(calls.get(), 1);

        for state in [
            VoiceoverState::Idle,
            recorded("t.wav", 1.0),
            error("boom"),
        ] {
            assert_eq!(mic_level_for_state(&state, &sampler), 0.0, "{state:?}");
        }
        assert_eq!(calls.get(), 1, "sampler is never called outside Recording");

        // Wild sampler output is clamped to a usable meter value.
        assert_eq!(mic_level_for_state(&recording(0.0), &|_| 7.5), 1.0);
        assert_eq!(mic_level_for_state(&recording(0.0), &|_| -3.0), 0.0);
        assert_eq!(mic_level_for_state(&recording(0.0), &|_| f32::NAN), 0.0);
        assert_eq!(sanitize_mic_level(f32::INFINITY), 0.0);
        assert_eq!(silence_mic_level(3.0), 0.0);
    }

    #[test]
    fn fake_mic_level_is_bounded_sine_decay() {
        // Marked FAKE: properties, not a real microphone.
        assert_eq!(fake_mic_level(0.0), 0.6, "sin(0)=0 -> 0.6 * exp(0)");
        assert_eq!(fake_mic_level(-5.0), fake_mic_level(0.0));
        assert_eq!(fake_mic_level(f64::NAN), fake_mic_level(0.0));
        for tenth in 0..=300 {
            let t = tenth as f64 / 10.0;
            let level = fake_mic_level(t);
            assert!(
                (0.0..=1.0).contains(&level),
                "t={t} level={level} out of range"
            );
        }
        // Decay: by 30 s the envelope has essentially silenced it, and
        // the late signal is far below the starting level.
        assert!(fake_mic_level(30.0) < 0.01, "decayed: {}", fake_mic_level(30.0));
        assert!(fake_mic_level(10.0) < fake_mic_level(0.0));
        // Sine bobble: it is not monotonic over the first seconds.
        assert!(fake_mic_level(0.5) < fake_mic_level(0.0) || fake_mic_level(0.5) > 0.6);
    }

    // --- Panel state -------------------------------------------------------------

    #[test]
    fn panel_defaults_and_device_name_field() {
        let panel = VoiceoverPanelState::default();
        assert_eq!(panel.state, VoiceoverState::Idle);
        assert_eq!(panel.device_name, DEFAULT_DEVICE_NAME);
        assert_eq!(panel.mic_level, 0.0);
        assert_eq!(panel.output_path, None);

        assert_eq!(
            VoiceoverPanelState::new("  USB Mic  ").device_name,
            "USB Mic"
        );
        assert_eq!(
            VoiceoverPanelState::new("").device_name,
            DEFAULT_DEVICE_NAME
        );
        let mut panel = VoiceoverPanelState::new("Boom");
        panel.set_device_name("   ");
        assert_eq!(panel.device_name, DEFAULT_DEVICE_NAME);
        // Direct field writes (panel text edit) still read back sensibly.
        panel.device_name = "  Field Mic ".to_string();
        assert_eq!(panel.effective_device_name(), "Field Mic");
        panel.device_name = "   ".to_string();
        assert_eq!(panel.effective_device_name(), DEFAULT_DEVICE_NAME);
    }

    #[test]
    fn panel_apply_record_tick_stop_round_trip() {
        let mut panel = VoiceoverPanelState::default();
        panel.record();
        assert_eq!(panel.state, recording(0.0));
        panel.tick(1.5, &|_| 0.5);
        assert_eq!(panel.state, recording(1.5));
        assert_eq!(panel.mic_level, 0.5);
        panel.tick(0.5, &|_| 2.0);
        assert_eq!(panel.state, recording(2.0));
        assert_eq!(panel.mic_level, 1.0, "sampler output clamped");
        panel.stop("take.wav", 2.0);
        assert_eq!(panel.state, recorded("take.wav", 2.0));
        assert_eq!(panel.mic_level, 0.0, "level clears when recording ends");
        panel.reset();
        assert_eq!(panel.state, VoiceoverState::Idle);
    }

    #[test]
    fn panel_tick_outside_recording_never_samples() {
        let calls = Cell::new(0u32);
        let sampler = |_elapsed: f64| {
            calls.set(calls.get() + 1);
            0.9
        };
        let mut panel = VoiceoverPanelState::default();
        panel.tick(1.0, &sampler);
        assert_eq!(panel.state, VoiceoverState::Idle);
        assert_eq!(panel.mic_level, 0.0);
        assert_eq!(calls.get(), 0);

        panel.record();
        panel.cancel();
        assert_eq!(panel.state, VoiceoverState::Idle);
        assert_eq!(panel.mic_level, 0.0);
    }

    #[test]
    fn panel_stop_button_without_backend_reports_not_wired() {
        // Guards the honest-TODO wording: if capture ever lands, this
        // constant (and the module TODO) must be revisited deliberately.
        assert!(CAPTURE_NOT_WIRED_ERROR.contains("cpal"));
        assert!(CAPTURE_NOT_WIRED_ERROR.contains("WASAPI"));
        let mut panel = VoiceoverPanelState::default();
        panel.record();
        // No output_path: the same dispatch the panel's Stop button makes.
        panel.fail(CAPTURE_NOT_WIRED_ERROR);
        assert_eq!(panel.state, error(CAPTURE_NOT_WIRED_ERROR));
        // Retry from Error works.
        panel.record();
        assert_eq!(panel.state, recording(0.0));
    }

    // --- Formatting + render smoke ------------------------------------------------

    #[test]
    fn format_duration_points() {
        assert_eq!(format_duration(0.0), "0:00.00");
        assert_eq!(format_duration(75.25), "1:15.25");
        assert_eq!(format_duration(3600.0), "60:00.00");
        assert_eq!(format_duration(f64::NAN), "0:00.00");
        assert_eq!(format_duration(-3.0), "0:00.00");
    }

    #[test]
    fn render_panel_smoke_idle_and_recording() {
        use egui::{Context, RawInput};

        let ctx = Context::default();
        let mut panel = VoiceoverPanelState::new("Test Mic");
        ctx.run(RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_voiceover_panel(ui, &mut panel, &|elapsed| fake_mic_level(elapsed));
            });
        });
        assert_eq!(panel.state, VoiceoverState::Idle);
        assert_eq!(panel.mic_level, 0.0);

        // While recording the render tick samples the fake meter.
        panel.record();
        ctx.run(RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_voiceover_panel(ui, &mut panel, &|elapsed| fake_mic_level(elapsed));
            });
        });
        assert!(panel.state.is_recording());
        assert!(
            panel.mic_level > 0.0,
            "fake sampler drove the meter: {}",
            panel.mic_level
        );
    }
}
