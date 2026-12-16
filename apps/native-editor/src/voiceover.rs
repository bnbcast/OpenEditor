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
//! Idle      --Record---------------------> Recording            (legacy direct path)
//! Idle      --StartMonitor---------------> Monitoring           (NEW: "Check level")
//! Monitoring--StopMonitor----------------> Idle                 (NEW)
//! Monitoring--BeginCountdown{..}---------> Countdown            (NEW; Recording if 0 s left)
//! Idle|Recorded|Error --BeginCountdown--> Countdown             (NEW; re-record with count-in)
//! Countdown --Tick{dt_sec}---------------> Countdown | Recording (at <= 0 s, NEW)
//! Countdown --Cancel | Stop | Esc--------> Idle                 (NEW; web: Stop in countdown = cancel)
//! Recording --Stop{path, duration_sec}--> Recorded              (legacy direct path, kept)
//! Recording --BeginSaving{path, dur}-----> Saving               (NEW two-step save, see below)
//! Saving    --Saved----------------------> Recorded             (NEW)
//! Recording --Cancel---------------------> Idle
//! Monitoring|Countdown|Recording|Saving --Fail{..}--> Error     (NEW for Monitoring/Countdown/Saving)
//! Recorded  --Record---------------------> Recording (re-record)
//! Recorded  --Reset----------------------> Idle
//! Error     --Record---------------------> Recording (retry)
//! Error     --Cancel | Reset-------------> Idle
//! *         --Reset----------------------> Idle
//! ```
//!
//! Legacy vs. new save path: `Stop` still goes straight `Recording ->
//! Recorded` so existing headless callers/tests keep working unchanged.
//! The web-faithful two-step path is `BeginSaving` (-> `Saving`, the
//! import/place-in-flight phase) then `Saved` (-> `Recorded`); an
//! integrator driving a real backend should prefer it. `Record` is
//! likewise the zero-count-in shortcut; the panel's Record button goes
//! through `BeginCountdown` whenever the countdown pref is > 0 s.
//!
//! Punch-in session layer (T2629): [`plan_punch_in_start`] validates a
//! record-while-playing request (timeline present, playback playing,
//! valid playhead/punch range) and returns the transport-sync plan
//! (seek target, play delay, count-in length, punch auto-stop and
//! latency-compensated placement start); [`VoiceoverPanelState::try_begin_punch_in`]
//! refuses honestly with a typed [`VoiceoverError`] -- mutating
//! nothing -- instead of entering `Countdown`/`Recording` silently,
//! and [`punch_in_playhead_action`] /
//! [`VoiceoverPanelState::sync_punch_in_playhead`] map each frame's
//! playhead to `WaitForPunchIn` / `BeginRecording` / `KeepRecording` /
//! `AutoStop` / `Refused(..)`. There is no metronome/click track in
//! the web recorder either (`voiceover-recorder.ts` start/stop/cancel
//! is timers + playback lead-in only): the count-in is the numeric
//! countdown plus playback running from `play_from`, exactly the
//! [`resolve_record_plan`] geometry. Transport seek/play/pause and
//! backend start/stop remain the app's job (see the docs on
//! [`VoiceoverPanelState::try_begin_punch_in`]).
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
//! # Audio capture: trait + cpal backend landed, app wiring pending
//!
//! T657 landed the backend-agnostic seam (the trait below, from
//! `ci-logs/VOICEOVER-CAPTURE-AUDIT.md` §4). T1046 (Phase 0+1 of
//! `ci-logs/VOICEOVER-BACKEND-RESEARCH.md`) adds the first real
//! implementation behind that unchanged trait, [`CpalCaptureBackend`]
//! (cpal 0.15 input stream on a dedicated capture thread + hound WAV
//! writer thread; see its docs for the output-path and level seams the
//! trait itself does not carry). [`NotWiredBackend`] remains the honest
//! placeholder. The app-side wiring (`app.rs` holding the backend,
//! `backend_wired = true`, the `monitor_level` sampler) is the next
//! integrator wave -- the panel itself still drives no backend:
//
//! - [`CaptureBackend`] trait (`start_monitor` / `start_recording` /
//!   `stop` -> [`RecordedTake`] / `cancel`, plus `enumerate_devices`
//!   -> `Vec<CaptureDevice>` with a default impl returning
//!   [`VoiceoverError::CaptureNotWired`]) plus the default
//!   [`NotWiredBackend`], whose every start/stop/enumeration returns
//!   [`VoiceoverError::CaptureNotWired`]. Typed failures travel as
//!   [`VoiceoverError`] (Display + `code()` / `web_error_kind()` codes
//!   mirroring the web recorder's error kinds).
//! - The panel state holds only `backend_wired: bool`, **not** a
//!   `Box<dyn CaptureBackend>`: the state derives `Clone`/`PartialEq`
//!   and is owned by the panel, so the trait object belongs in the app
//!   (which diffs/drives the state and swaps a real backend in later).
//!   TODO(integrator): hold a [`CpalCaptureBackend`] in the app, set
//!   `backend_wired = true`, pass `&|_| backend.monitor_level()` as the
//!   meter sampler, call `set_output_path`/`set_output_directory`
//!   before `start_recording`, drive the backend by diffing panel
//!   state (see [`CpalCaptureBackend`]), and dispatch
//!   `BeginSaving`/`Saved` (or legacy `Stop`) with the real file -- or
//!   `FailWith` on a stream error. TODO(wasapi): on Windows evaluate
//!   the WASAPI paths cpal builds on (and WinRT mic APIs in
//!   `MIGRATION.md` §3.1/§4.9) for enumeration/permission handling.
//! - The panel's own Stop button therefore still cannot produce a file
//!   on its own: with no [`VoiceoverPanelState::output_path`] set by an
//!   integrator it dispatches [`VoiceoverEvent::Fail`] with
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

use std::fmt;
use std::fs::File;
use std::io::{Cursor, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use egui::{Button, Checkbox, Color32, ProgressBar, Slider, TextEdit, Ui};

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
/// Maximum pre-roll/countdown, seconds (web `MAX_PRE_ROLL_SECONDS`).
pub const MAX_PRE_ROLL_SECONDS: f32 = 5.0;
/// Web default pre-roll (`DEFAULT_VOICE_OVER_PREFS.preRoll = 3`); also
/// the fallback of the web-faithful [`clamp_pre_roll`] for non-finite
/// input. Note [`VoiceoverPrefs::sanitized`] differs deliberately:
/// the task spec for the native prefs struct sanitizes NaN -> 0.
pub const DEFAULT_PRE_ROLL_SECONDS: f32 = 3.0;
/// Shortest In/Out range that counts as a punch range, seconds
/// (web `MIN_PUNCH_SECONDS`).
pub const MIN_PUNCH_SECONDS: f64 = 0.05;
/// Tolerance for [`MIN_PUNCH_SECONDS`] comparisons: decimal-exact
/// minimum lengths can land just under the threshold in binary
/// (`2.05 - 2.0 == 0.04999999999999982 < 0.05` in f64), so an exactly
/// minimum-length punch must still count.
const MIN_PUNCH_EPSILON_SECONDS: f64 = 1e-9;
/// Largest input latency compensated when placing a take, seconds
/// (web `MAX_LATENCY_COMPENSATION_SECONDS`).
pub const MAX_LATENCY_COMPENSATION_SECONDS: f64 = 0.25;
/// Name prefix for auto-created voice-over tracks
/// (web `VOICE_OVER_TRACK_NAME`); track creation itself is the
/// integrator's placement wave.
pub const VOICE_OVER_TRACK_NAME: &str = "Voice Over";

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

/// `mm:ss.s` label for the recording timer (T1928), e.g. `65.5` ->
/// `"01:05.5"`. Pure delegate to [`crate::preview::format_timecode`]:
/// that delegate sanitizes negative/non-finite input to 0, so such
/// input naturally yields `"00:00.0"` here with no extra guard.
pub fn recording_elapsed_label(elapsed_sec: f64) -> String {
    crate::preview::format_timecode(elapsed_sec)
}

/// Seconds elapsed since `started_instant` (T1928): the wall-clock
/// counterpart of [`recording_elapsed_label`]'s input, for callers
/// timing a take from a stored `Instant` rather than accumulating
/// frame dt into the state. Distinct from the
/// `VoiceoverState::recording_elapsed_sec` accessor, which reads the
/// accumulated elapsed stored in the state.
pub fn recording_elapsed_sec(started_instant: std::time::Instant) -> f64 {
    started_instant.elapsed().as_secs_f64()
}

// ---------------------------------------------------------------------------
// Prefs + pure logic transliterated from web `voiceover-logic.ts`
// (clampPreRoll / punchRange / resolveRecordPlan / planTimings /
// countdownSeconds / takeTimelineStart / peakLevel), adapted to the
// native prefs shape: deviceId "" <-> `device_name: None`,
// preRoll <-> `countdown_sec`, targetTrackId "" <-> `target_track: None`,
// muteDuringRecord <-> `muted_while_recording`. Web `punch` bool has no
// prefs field here: plan punching is driven by the panel's In/Out marks
// being present (see [`punch_plan`]), and the T1671 playhead gate lives
// in [`PunchSettings`] on the panel state (see [`should_record_at`]).
// ---------------------------------------------------------------------------

/// Clamp a countdown/pre-roll value to `0.0..=5.0`; non-finite -> `0.0`
/// (native sanitize convention; see [`DEFAULT_PRE_ROLL_SECONDS`] for
/// the web-faithful variant used by [`clamp_pre_roll`]).
pub fn clamp_countdown_sec(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, MAX_PRE_ROLL_SECONDS)
    } else {
        0.0
    }
}

/// Web `clampPreRoll`: non-finite -> default (3), round to whole
/// seconds, clamp `0..=5`. Transliterated for [`resolve_record_plan`];
/// the panel prefs struct uses the unrounded [`clamp_countdown_sec`].
pub fn clamp_pre_roll(value: f64) -> f64 {
    if !value.is_finite() {
        return DEFAULT_PRE_ROLL_SECONDS as f64;
    }
    value.round().clamp(0.0, MAX_PRE_ROLL_SECONDS as f64)
}

/// Remembered voiceover preferences (native shape). Defaults mirror
/// web `DEFAULT_VOICE_OVER_PREFS`: system-default device, 3 s
/// countdown, new Voice Over track, mute playback while recording.
#[derive(Debug, Clone, PartialEq)]
pub struct VoiceoverPrefs {
    /// Chosen input device name; `None` = system default microphone.
    pub device_name: Option<String>,
    /// Countdown (pre-roll) seconds before recording starts,
    /// clamped `0.0..=5.0` by [`Self::sanitized`].
    pub countdown_sec: f32,
    /// Destination audio-track index; `None` = new Voice Over track.
    pub target_track: Option<usize>,
    /// Mute timeline playback while recording (speaker bleed guard).
    pub muted_while_recording: bool,
}

impl Default for VoiceoverPrefs {
    fn default() -> Self {
        Self {
            device_name: None,
            countdown_sec: DEFAULT_PRE_ROLL_SECONDS,
            target_track: None,
            muted_while_recording: true,
        }
    }
}

impl VoiceoverPrefs {
    /// Clean copy: device trimmed (blank -> `None`), countdown clamped
    /// `0.0..=5.0` with non-finite -> `0.0`.
    pub fn sanitized(&self) -> Self {
        Self {
            device_name: self.device_name.as_ref().and_then(|name| {
                let trimmed = name.trim();
                if trimmed.is_empty() {
                    None
                } else {
                    Some(trimmed.to_string())
                }
            }),
            countdown_sec: clamp_countdown_sec(self.countdown_sec),
            target_track: self.target_track,
            muted_while_recording: self.muted_while_recording,
        }
    }

    /// Sanitize in place (see [`Self::sanitized`]).
    pub fn sanitize(&mut self) {
        *self = self.sanitized();
    }

    /// The countdown value after sanitizing (what the panel acts on).
    pub fn effective_countdown_sec(&self) -> f32 {
        clamp_countdown_sec(self.countdown_sec)
    }
}

/// Input-latency compensation amount, seconds: the reported latency
/// clamped to `0.0..=0.25` (`None`/non-finite/negative -> `0.0`).
/// Web folds this into `takeTimelineStart`; split out here per spec.
pub fn compensate_latency_sec(latency_sec: Option<f64>) -> f64 {
    match latency_sec {
        Some(latency) if latency.is_finite() && latency > 0.0 => {
            latency.min(MAX_LATENCY_COMPENSATION_SECONDS)
        }
        _ => 0.0,
    }
}

/// Web `takeTimelineStart`: where a take lands on the timeline -- the
/// planned start moved earlier by the (capped) input latency, never
/// before 0.
pub fn take_timeline_start(record_start_sec: f64, latency_sec: Option<f64>) -> f64 {
    let start = sanitize_seconds(record_start_sec) - compensate_latency_sec(latency_sec);
    if start > 0.0 {
        start
    } else {
        0.0
    }
}

/// Whole seconds shown on the countdown ("3 2 1"); 0 once recording
/// may begin. Web `countdownSeconds(remainingMs)`, transliterated.
pub fn countdown_seconds(remaining_ms: f64) -> u32 {
    if !remaining_ms.is_finite() || remaining_ms <= 0.0 {
        0
    } else {
        (remaining_ms / 1000.0).ceil() as u32
    }
}

/// Whole seconds remaining of a countdown given in seconds (the
/// display counterpart of [`countdown_seconds`]): `ceil`, 0 when
/// `<= 0` or non-finite.
pub fn countdown_remaining_sec(remaining_sec: f64) -> u32 {
    if !remaining_sec.is_finite() || remaining_sec <= 0.0 {
        0
    } else {
        remaining_sec.ceil() as u32
    }
}

/// One punch range as `(in_sec, out_sec)` timeline seconds: the
/// clamped-start pair produced by `punch_marks_range` /
/// `clamped_punch_bounds` and consumed as `Option<PunchRange>`
/// punch marks by the placement helpers.
pub type PunchRange = (f64, f64);

/// Whether a punch length meets [`MIN_PUNCH_SECONDS`], tolerating
/// binary float representation error ([`MIN_PUNCH_EPSILON_SECONDS`])
/// so a decimal-exact minimum length counts.
fn punch_length_meets_minimum(length_sec: f64) -> bool {
    length_sec >= MIN_PUNCH_SECONDS - MIN_PUNCH_EPSILON_SECONDS
}

/// Web `punchRange` (marks only, playhead-independent): the In/Out
/// marks are a punch range only when Out - In >=
/// [`MIN_PUNCH_SECONDS`] (with the float tolerance of
/// [`punch_length_meets_minimum`]); start clamped at 0. Returns
/// `None` for non-finite marks or a too-short/inverted range (the
/// end-before-clamped-start guard is a native sanity tightening).
/// Retained (private) for [`punch_plan`] / [`resolve_record_plan`];
/// the public playhead-gated [`punch_range`] below is the T1671
/// record-only-inside gate and does not apply the web minimum.
fn punch_marks_range(mark_in_sec: f64, mark_out_sec: f64) -> Option<PunchRange> {
    if !mark_in_sec.is_finite() || !mark_out_sec.is_finite() {
        return None;
    }
    if !punch_length_meets_minimum(mark_out_sec - mark_in_sec) {
        return None;
    }
    let start = mark_in_sec.max(0.0);
    if mark_out_sec <= start {
        return None;
    }
    Some((start, mark_out_sec))
}

// ---------------------------------------------------------------------------
// Punch-in gate (T1671; MIGRATION 3.9.1 PARTIAL): lib-side record-only-
// inside-the-punch helpers over panel-held [`PunchSettings`]. These are
// pure level checks (stateless: no edge detection, no transport, no
// device) complementing the [`PunchCrossingTracker`] edge detector and
// [`punch_plan`]; the app transport feed that drives them per frame is
// a follow-up (see the snippet on [`should_record_at`]). The legacy
// `punch_in_sec`/`punch_out_sec` panel marks still feed `punch_plan`;
// an integrator setting `punch` from the same timeline marks should
// set both from one source.
// ---------------------------------------------------------------------------

/// Panel punch-in settings (T1671): whether recording is gated to a
/// timeline In/Out range, and that range in seconds. Default is
/// disabled (`enabled: false`, both marks `0.0`), so a fresh panel
/// records unpunched exactly as before.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct PunchSettings {
    /// Punch gate on: record only inside `[in_sec, out_sec)`.
    pub enabled: bool,
    /// Punch-In timeline mark, seconds.
    pub in_sec: f64,
    /// Punch-Out timeline mark, seconds.
    pub out_sec: f64,
}

impl PunchSettings {
    /// Sanitizing constructor (see [`Self::sanitized`]).
    pub fn new(enabled: bool, in_sec: f64, out_sec: f64) -> Self {
        Self {
            enabled,
            in_sec,
            out_sec,
        }
        .sanitized()
    }

    /// Clean copy: marks sanitized to `>= 0` (non-finite/negative ->
    /// `0.0`, the module convention); `enabled` carried verbatim.
    /// An enabled-but-invalid range (Out <= In after sanitizing) is
    /// kept as-is for display/editing -- the gating helpers treat it
    /// as never-inside / never-auto-stop rather than silently
    /// disabling the gate.
    pub fn sanitized(&self) -> Self {
        Self {
            enabled: self.enabled,
            in_sec: sanitize_seconds(self.in_sec),
            out_sec: sanitize_seconds(self.out_sec),
        }
    }

    /// Sanitize in place (see [`Self::sanitized`]).
    pub fn sanitize(&mut self) {
        *self = self.sanitized();
    }

    /// The clamped `(in, out)` range when the (sanitized) marks are
    /// finite with Out > In, else `None`. Independent of `enabled`
    /// and of any playhead (cf. [`punch_range`]).
    pub fn range(&self) -> Option<PunchRange> {
        let settings = self.sanitized();
        clamped_punch_bounds(settings.in_sec, settings.out_sec)
    }

    /// Whether recording at `playhead_sec` is inside the gate (see
    /// the free `should_record_at` function).
    pub fn should_record_at(&self, playhead_sec: f64) -> bool {
        punch_should_record_at(self, playhead_sec)
    }

    /// Whether `playhead_sec` has reached punch-Out (see the free
    /// `punch_auto_stop_at` function).
    pub fn punch_auto_stop_at(&self, playhead_sec: f64) -> bool {
        punch_should_auto_stop_at(self, playhead_sec)
    }
}

/// Clamped punch bounds shared by the T1671 gate: both marks finite
/// (start clamped at 0), Out strictly after the clamped start.
fn clamped_punch_bounds(in_sec: f64, out_sec: f64) -> Option<PunchRange> {
    if !in_sec.is_finite() || !out_sec.is_finite() {
        return None;
    }
    let start = in_sec.max(0.0);
    if out_sec <= start {
        return None;
    }
    Some((start, out_sec))
}

/// Playhead-gated punch range (T1671): `Some((in, out))` only when
/// recording at `playhead_sec` is inside the punch -- record only
/// inside the punch range -- else `None`.
///
/// Rules: both marks must be present and finite with Out > In (the
/// In mark clamped at 0; a finite negative playhead likewise clamps
/// to 0). The range is half-open `[in, out)`: the playhead at In is
/// inside (recording starts), at/after Out it is outside (see
/// `punch_auto_stop_at`). No minimum-length gate here (any
/// Out > In counts); the web [`MIN_PUNCH_SECONDS`] gate lives in
/// the marks-only plan helper used by [`punch_plan`] /
/// [`resolve_record_plan`]. A non-finite playhead or mark is never
/// inside.
pub fn punch_range(
    playhead_sec: f64,
    punch_in: Option<f64>,
    punch_out: Option<f64>,
) -> Option<PunchRange> {
    let (in_sec, out_sec) = (punch_in?, punch_out?);
    if !playhead_sec.is_finite() {
        return None;
    }
    let (start, end) = clamped_punch_bounds(in_sec, out_sec)?;
    let playhead_sec = playhead_sec.max(0.0);
    if playhead_sec >= start && playhead_sec < end {
        Some((start, end))
    } else {
        None
    }
}

fn punch_should_record_at(settings: &PunchSettings, playhead_sec: f64) -> bool {
    let settings = settings.sanitized();
    if !settings.enabled {
        return true;
    }
    punch_range(
        playhead_sec,
        Some(settings.in_sec),
        Some(settings.out_sec),
    )
    .is_some()
}

fn punch_should_auto_stop_at(settings: &PunchSettings, playhead_sec: f64) -> bool {
    let settings = settings.sanitized();
    if !settings.enabled || !playhead_sec.is_finite() {
        return false;
    }
    clamped_punch_bounds(settings.in_sec, settings.out_sec)
        .is_some_and(|(_, out_sec)| sanitize_seconds(playhead_sec) >= out_sec)
}

/// Whether recording is allowed at `playhead_sec` under the panel's
/// punch settings (T1671): disabled -> always `true`; enabled ->
/// only inside the punch range ([`punch_range`]: `[in, out)` for a
/// finite playhead and a valid Out > In range, otherwise `false`).
pub fn should_record_at(state: &VoiceoverPanelState, playhead_sec: f64) -> bool {
    punch_should_record_at(&state.punch, playhead_sec)
}

/// Whether the take must auto-stop at `playhead_sec` (T1671):
/// enabled with a valid range and `playhead >= out` -> `true`;
/// disabled, invalid-range, or non-finite playhead -> `false`.
///
/// App wiring (follow-up, not in this module): the transport owns
/// the playhead, the panel/backend stay transport-free, so the app
/// feeds the playhead each frame, e.g.
///
/// ```ignore
/// // app.rs, once per frame while recording:
/// let playhead = transport.playhead_sec();
/// self.voiceover.playhead_sec = playhead;
/// if !voiceover::should_record_at(&self.voiceover, playhead) {
///     // outside [in, out): punch-in not reached yet / already past
///     // out -- the integrator gates capture start/discards here.
/// }
/// if voiceover::punch_auto_stop_at(&self.voiceover, playhead) {
///     let take = voiceover::stop_recording(&mut backend)?;
///     self.voiceover.begin_saving(take.path, take.duration_sec);
/// }
/// ```
pub fn punch_auto_stop_at(state: &VoiceoverPanelState, playhead_sec: f64) -> bool {
    punch_should_auto_stop_at(&state.punch, playhead_sec)
}

/// Peak level `0.0..=1.0` of 8-bit time-domain samples (128 = silence).
/// Web `peakLevel`, transliterated for backend meter producers.
pub fn peak_level(samples: &[u8]) -> f32 {
    let mut peak = 0.0f32;
    for &sample in samples {
        let v = (sample as i32 - 128).unsigned_abs() as f32 / 128.0;
        if v > peak {
            peak = v;
        }
    }
    peak.min(1.0)
}

/// Sanitized punch plan for one take: record from `record_from_sec`
/// until `stop_at_sec` (`None` = record until manually stopped).
#[derive(Debug, Clone, PartialEq)]
pub struct PunchPlan {
    /// Timeline time recording starts (punch In, else the playhead).
    pub record_from_sec: f64,
    /// Timeline time recording stops by itself (punch Out), if punched.
    pub stop_at_sec: Option<f64>,
}

impl Default for PunchPlan {
    fn default() -> Self {
        Self {
            record_from_sec: 0.0,
            stop_at_sec: None,
        }
    }
}

impl PunchPlan {
    /// Clean copy: times sanitized to `>= 0`; a stop at/before 0 (or
    /// non-finite, which sanitizes to 0) becomes `None`.
    pub fn sanitized(&self) -> Self {
        Self {
            record_from_sec: sanitize_seconds(self.record_from_sec),
            stop_at_sec: self.stop_at_sec.and_then(|stop| {
                let stop = sanitize_seconds(stop);
                if stop > 0.0 {
                    Some(stop)
                } else {
                    None
                }
            }),
        }
    }

    /// Whether recording is bounded by a punch-Out time.
    pub fn is_punched(&self) -> bool {
        self.stop_at_sec.is_some()
    }

    /// Punched length in seconds, `None` when unpunched.
    pub fn duration_sec(&self) -> Option<f64> {
        self.stop_at_sec
            .map(|stop| (stop - sanitize_seconds(self.record_from_sec)).max(0.0))
    }
}

/// Resolve the punch plan for a take (native counterpart of web
/// `resolveRecordPlan`'s recordStart/recordEnd, plus an explicit
/// timeline `duration_sec` clamp): a valid punch range (both marks
/// present, Out - In >= [`MIN_PUNCH_SECONDS`]) records from In to Out
/// regardless of the playhead; anything else (missing/inverted/
/// too-short marks, non-finite) falls back to the playhead, recorded
/// until stopped. All times clamp into `0..=duration_sec` when
/// `duration_sec` is finite and > 0; a non-positive/non-finite
/// duration means "unknown/unbounded" (no upper clamp).
pub fn punch_plan(
    playhead_sec: f64,
    punch_in_sec: Option<f64>,
    punch_out_sec: Option<f64>,
    duration_sec: f64,
) -> PunchPlan {
    let bound = if duration_sec.is_finite() && duration_sec > 0.0 {
        Some(duration_sec)
    } else {
        None
    };
    let clamp = |t: f64| -> f64 {
        let t = sanitize_seconds(t);
        match bound {
            Some(max) => t.min(max),
            None => t,
        }
    };
    let playhead = clamp(playhead_sec);

    let punched = match (punch_in_sec, punch_out_sec) {
        (Some(mark_in), Some(mark_out)) => punch_marks_range(mark_in, mark_out).and_then(|(start, end)| {
            let (start, end) = (clamp(start), clamp(end));
            if punch_length_meets_minimum(end - start) {
                Some((start, end))
            } else {
                None
            }
        }),
        _ => None,
    };

    match punched {
        Some((start, end)) => PunchPlan {
            record_from_sec: start,
            stop_at_sec: Some(end),
        },
        None => PunchPlan {
            record_from_sec: playhead,
            stop_at_sec: None,
        },
    }
}

// ---------------------------------------------------------------------------
// Punch-crossing detector (T882): pure per-frame edge detector over a
// [`PunchPlan`]. T657 defined the plan but no transport coupling
// represented punch auto-stop in the state machine; this tracker is
// the polling seam for it -- the integrator feeds each frame's
// playhead and reacts to the crossing (see [`is_auto_stop`]). It never
// touches the transport, the lifecycle state, or any device itself.
// ---------------------------------------------------------------------------

/// One punch-boundary crossing reported by
/// [`PunchCrossingTracker::observe`] for a single tick. At most one
/// crossing is reported per tick (see the priority order there).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PunchCrossing {
    /// Playhead moved from before `record_from_sec` to at/after it.
    /// Fires for punched and unpunched plans alike (an unpunched plan's
    /// `record_from_sec` is the playhead at plan time).
    EnteredPunch,
    /// Playhead moved from at/after the punch-Out (`stop_at_sec`) back
    /// to before it (a seek back across the stop point). Only possible
    /// on a punched plan; reported even when the seek lands before
    /// `record_from_sec` too (the stop crossing is the one tick edge).
    ExitedPunch,
    /// Playhead moved from before the punch-Out to at/after it: the
    /// punch auto-stop point. This is the only auto-stop crossing
    /// (see [`is_auto_stop`]). When a single tick jumps over the whole
    /// punch (both `EnteredPunch` edges hold), this wins.
    ReachedPunchOut,
}

/// Whether a [`PunchCrossing`] observation means "auto-stop the take
/// now": only [`PunchCrossing::ReachedPunchOut`] does.
pub fn is_auto_stop(crossing: Option<PunchCrossing>) -> bool {
    matches!(crossing, Some(PunchCrossing::ReachedPunchOut))
}

/// Stateful edge detector over a [`PunchPlan`]: feed it the playhead
/// once per frame ([`Self::observe`]) and it reports the tick on
/// which a punch boundary is crossed. Pure and transport-free; all
/// state is the last observed playhead plus the installed plan.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PunchCrossingTracker {
    /// Last finite playhead observed (already sanitized), if any.
    prev_playhead: Option<f64>,
    /// Installed plan (sanitized on [`Self::set_plan`]); `None` = no
    /// detection (observations only track `prev_playhead`).
    plan: Option<PunchPlan>,
}

impl PunchCrossingTracker {
    /// Empty tracker: no plan and no previous playhead, so the first
    /// finite [`Self::observe`] only establishes the baseline.
    pub fn new() -> Self {
        Self {
            prev_playhead: None,
            plan: None,
        }
    }

    /// Install / replace the plan (`None` clears it). The stored plan
    /// is sanitized ([`PunchPlan::sanitized`]): a non-finite
    /// `record_from_sec` becomes `0.0` and a stop at/before `0` (or
    /// non-finite) becomes `None` (unpunched).
    ///
    /// `prev_playhead` is deliberately **kept**: a plan change mid-play
    /// is evaluated on the next [`Self::observe`] against the new
    /// thresholds using the last observed playhead as `prev`. So
    /// installing a plan when the playhead is already inside the new
    /// punch reports no spurious `EnteredPunch`, while a new
    /// threshold lying between the last sample and the next one
    /// registers as a crossing on that next tick.
    pub fn set_plan(&mut self, plan: Option<PunchPlan>) {
        self.plan = plan.map(|plan| plan.sanitized());
    }

    /// Feed this frame's playhead and report the boundary crossed
    /// since the previous finite sample, if any.
    ///
    /// Semantics:
    ///
    /// - A non-finite `playhead_sec` returns `None` and changes **no**
    ///   state (`prev_playhead` and the plan are untouched), so a
    ///   garbage frame can neither fire nor swallow a crossing. A
    ///   finite negative playhead instead sanitizes to `0.0` (the
    ///   module convention, see `sanitize_seconds`) and is processed.
    /// - The first finite sample after [`Self::new`] / [`Self::reset`]
    ///   is a baseline: it is recorded and returns `None`, even if it
    ///   is already inside or beyond the punch -- an edge detector
    ///   needs a previous sample to define a crossing.
    /// - Every finite sample updates `prev_playhead` (crossing or
    ///   not), including samples taken while no plan is installed;
    ///   with no plan the result is always `None`.
    /// - Otherwise, with `prev` = previous sample and `now` = this
    ///   one, at most one crossing is reported, checked in this order:
    ///   1. `prev < stop && now >= stop` (punched plans only) ->
    ///      [`PunchCrossing::ReachedPunchOut`];
    ///   2. `prev >= stop && now < stop` (punched plans only) ->
    ///      [`PunchCrossing::ExitedPunch`];
    ///   3. `prev < record_from_sec && now >= record_from_sec` ->
    ///      [`PunchCrossing::EnteredPunch`].
    ///
    ///   Checking the stop edges first makes the stop win when both
    ///   edges hold in one tick -- e.g. a seek jump from before the
    ///   punch to beyond its Out reports `ReachedPunchOut`, not
    ///   `EnteredPunch`, so the integrator's auto-stop still triggers.
    pub fn observe(&mut self, playhead_sec: f64) -> Option<PunchCrossing> {
        if !playhead_sec.is_finite() {
            return None;
        }
        let now = sanitize_seconds(playhead_sec);
        // Record `now` as the previous sample for the next tick even
        // when this tick is a baseline, has no plan, or crosses.
        let prev = match self.prev_playhead.replace(now) {
            Some(prev) => prev,
            None => return None,
        };
        let plan = self.plan.as_ref()?;
        if let Some(stop_at_sec) = plan.stop_at_sec {
            let stop_at_sec = sanitize_seconds(stop_at_sec);
            if prev < stop_at_sec && now >= stop_at_sec {
                return Some(PunchCrossing::ReachedPunchOut);
            }
            if prev >= stop_at_sec && now < stop_at_sec {
                return Some(PunchCrossing::ExitedPunch);
            }
        }
        let record_from_sec = sanitize_seconds(plan.record_from_sec);
        if prev < record_from_sec && now >= record_from_sec {
            return Some(PunchCrossing::EnteredPunch);
        }
        None
    }

    /// Clear both the previous playhead and the plan (back to
    /// [`Self::new`]): the next finite [`Self::observe`] is a fresh
    /// baseline returning `None`, and detection stays off until
    /// [`Self::set_plan`] installs a plan again. Use between takes /
    /// transport resets so a stale plan cannot auto-stop a later one.
    pub fn reset(&mut self) {
        *self = Self::new();
    }
}

/// Web `RecordPlanInput` (loop marks = punch marks).
#[derive(Debug, Clone, PartialEq)]
pub struct RecordPlanInput {
    /// Current playhead, seconds.
    pub playhead_sec: f64,
    /// Configured pre-roll, seconds (clamped/rounded via
    /// [`clamp_pre_roll`]).
    pub pre_roll_sec: f64,
    /// Record only between the In/Out marks.
    pub punch: bool,
    /// Timeline loop-In mark, seconds.
    pub mark_in_sec: f64,
    /// Timeline loop-Out mark, seconds.
    pub mark_out_sec: f64,
}

/// Web `RecordPlan`: the full transport-facing plan. The integrator's
/// transport coupling (pause/seek/play-delay, auto-stop) consumes
/// this; the panel/countdown state uses the simpler [`PunchPlan`].
#[derive(Debug, Clone, PartialEq)]
pub struct RecordPlan {
    /// Whether recording is bounded by the In/Out marks.
    pub punched: bool,
    /// Timeline time recording starts; where the take is placed.
    pub record_start_sec: f64,
    /// Timeline time recording stops by itself; `None` = until stopped.
    pub record_end_sec: Option<f64>,
    /// Countdown length in seconds (always the configured pre-roll).
    pub pre_roll_sec: f64,
    /// Timeline time playback starts from during the pre-roll.
    pub play_from_sec: f64,
    /// Seconds the transport waits before playing; > 0 only when the
    /// start is closer to 0 than the pre-roll.
    pub play_delay_sec: f64,
}

/// Web `resolveRecordPlan`, transliterated: playback starts
/// `pre_roll` seconds before the start; when that would be before 0
/// the playhead waits at 0, so playback reaches the start exactly
/// when recording begins.
pub fn resolve_record_plan(input: &RecordPlanInput) -> RecordPlan {
    let pre_roll = clamp_pre_roll(input.pre_roll_sec);
    let range = if input.punch {
        punch_marks_range(input.mark_in_sec, input.mark_out_sec)
    } else {
        None
    };
    let record_start = match range {
        Some((start, _)) => start,
        None => sanitize_seconds(input.playhead_sec),
    };
    let play_from = (record_start - pre_roll).max(0.0);
    RecordPlan {
        punched: range.is_some(),
        record_start_sec: record_start,
        record_end_sec: range.map(|(_, end)| end),
        pre_roll_sec: pre_roll,
        play_from_sec: play_from,
        play_delay_sec: (pre_roll - (record_start - play_from)).max(0.0),
    }
}

/// Web `planTimings` result: milliseconds from "record" until the
/// recorder starts, then how long a punched take runs.
#[derive(Debug, Clone, PartialEq)]
pub struct PlanTimings {
    /// Delay before recording starts (the countdown length).
    pub start_after_ms: u64,
    /// Punched take length, or `None` when recording until stopped.
    pub auto_stop_after_ms: Option<u64>,
}

/// Web `planTimings`, transliterated.
pub fn plan_timings(plan: &RecordPlan) -> PlanTimings {
    let start_after_ms = (sanitize_seconds(plan.pre_roll_sec) * 1000.0).round() as u64;
    let auto_stop_after_ms = plan.record_end_sec.map(|end| {
        (sanitize_seconds(end - plan.record_start_sec) * 1000.0).round() as u64
    });
    PlanTimings {
        start_after_ms,
        auto_stop_after_ms,
    }
}

// ---------------------------------------------------------------------------
// Punch-in session layer (T2629): validated record-while-playing entry
// plus per-frame playhead sync, as pure functions over the pieces
// above. Web counterpart: `voiceover-recorder.ts` `start()` (resolve
// plan, pause, seek to `playFrom`, play after `playDelay`, countdown,
// `beginRecording`, auto-stop timer) and its `stop()`/`cancel()`
// (pause + seek back to the original playhead). This module still
// owns no transport and no backend: the plan carries the seek/delay
// numbers, the playhead action carries the per-frame decision, and
// the app performs the transport/backend calls (see
// `VoiceoverPanelState::try_begin_punch_in`).
//
// Deliberate native tightening vs. the web timers: a punch-in take is
// REFUSED (not silently started/continued) when there is no timeline,
// playback is not playing, or playback stops mid-take. The legacy
// direct `Record`/`start_take` paths are untouched and still record
// with the transport stopped; only this punch-in entry insists on a
// rolling timeline, because a frozen/jumping playhead would capture
// audio that cannot be placed at the planned start honestly.
// ---------------------------------------------------------------------------

/// Honest refusal of a punch-in start or of a mid-take playhead sync:
/// no timeline, playback not rolling, bad playhead, or bad punch
/// range. [`Self::message`] is display-ready; [`Self::to_error`]
/// wraps it as [`VoiceoverError::InvalidTransition`] (`code()`
/// `"invalid-transition"`, web kind `failed` -- the web recorder has
/// no counterpart, it would have started timers instead).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PunchInRefusal {
    /// No timeline to record against: `timeline_duration_sec` is
    /// non-finite or `<= 0.0` (the unbounded sentinel of
    /// [`punch_plan`] is NOT accepted here -- punch-in needs a real
    /// end to sync against).
    NoTimeline,
    /// Playback is not playing at punch-in start. Use Play first, or
    /// the direct Record path for a stopped take.
    PlaybackNotPlaying,
    /// Playback stopped/paused mid-countdown or mid-take (the
    /// per-frame counterpart of [`Self::PlaybackNotPlaying`]).
    PlaybackStopped,
    /// Non-finite playhead (start) or non-finite playhead sample
    /// (mid-take sync). A finite negative playhead instead sanitizes
    /// to `0.0`, the module convention.
    InvalidPlayhead,
    /// Sanitized playhead is at/after the (finite, positive) timeline
    /// end: there is nothing left to play/record.
    PlayheadBeyondTimeline,
    /// Punch requested but the marks are missing, non-finite,
    /// inverted, shorter than [`MIN_PUNCH_SECONDS`], or clamped by
    /// the timeline end to shorter than that minimum.
    InvalidPunchRange,
    /// A take/countdown/save is already in flight (produced only by
    /// [`VoiceoverPanelState::try_begin_punch_in`]; the pure planner
    /// is stateless and never returns it).
    AlreadyInProgress,
}

impl PunchInRefusal {
    /// Display-ready refusal reason.
    pub fn message(&self) -> &'static str {
        match self {
            Self::NoTimeline => {
                "Punch-in recording needs a timeline: open or create a project with content, then record while playing"
            }
            Self::PlaybackNotPlaying => {
                "Punch-in recording needs playback to be playing: press Play first (or use Record for a direct take)"
            }
            Self::PlaybackStopped => {
                "Punch-in recording stopped because playback is no longer playing"
            }
            Self::InvalidPlayhead => "Punch-in recording has no valid playhead position",
            Self::PlayheadBeyondTimeline => {
                "Punch-in recording cannot start at or past the end of the timeline"
            }
            Self::InvalidPunchRange => {
                "Punch-in needs valid In/Out marks at least 0.05s apart inside the timeline (set the timeline In/Out marks first)"
            }
            Self::AlreadyInProgress => {
                "Punch-in recording is already in progress (or a take is being saved)"
            }
        }
    }

    /// This refusal as a typed [`VoiceoverError`].
    pub fn to_error(&self) -> VoiceoverError {
        VoiceoverError::InvalidTransition(self.message().to_string())
    }
}

impl fmt::Display for PunchInRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.message())
    }
}

/// Inputs for one punch-in start ([`plan_punch_in_start`]). Times are
/// seconds; sanitizing/clamping happens inside the planner, so dirty
/// values are refused or cleaned there, never silently trusted.
#[derive(Debug, Clone, PartialEq)]
pub struct PunchInRequest {
    /// Current playhead, seconds.
    pub playhead_sec: f64,
    /// Timeline duration, seconds. Must be finite and `> 0.0`
    /// (see [`PunchInRefusal::NoTimeline`]).
    pub timeline_duration_sec: f64,
    /// Whether transport playback is currently playing. Punch-in
    /// refuses unless `true` (see [`PunchInRefusal::PlaybackNotPlaying`]).
    pub playback_playing: bool,
    /// Record only between the In/Out marks (web `prefs.punch`).
    pub punch_enabled: bool,
    /// Punch-In mark, seconds (`None` = unset; refusing when
    /// `punch_enabled`).
    pub punch_in_sec: Option<f64>,
    /// Punch-Out mark, seconds (`None` = unset; refusing when
    /// `punch_enabled`).
    pub punch_out_sec: Option<f64>,
    /// Count-in/pre-roll seconds (web `prefs.preRoll`; rounded and
    /// clamped `0..=5` by [`clamp_pre_roll`] in the plan).
    pub countdown_sec: f64,
    /// Reported input latency, seconds, for the placement start
    /// ([`take_timeline_start`]; `None` = no compensation).
    pub input_latency_sec: Option<f64>,
}

impl PunchInRequest {
    /// Build a request from the panel's synced fields (playhead,
    /// timeline duration, legacy punch marks, countdown pref) plus
    /// the transport facts only the app owns (`playback_playing`,
    /// whether the punch toggle is on, input latency). The app reads
    /// `punch_enabled` from its timeline loop-range toggle/marks and
    /// feeds both from the same source as the marks.
    pub fn from_panel(
        panel: &VoiceoverPanelState,
        playback_playing: bool,
        punch_enabled: bool,
        input_latency_sec: Option<f64>,
    ) -> Self {
        Self {
            playhead_sec: panel.playhead_sec,
            timeline_duration_sec: panel.timeline_duration_sec,
            playback_playing,
            punch_enabled,
            punch_in_sec: panel.punch_in_sec,
            punch_out_sec: panel.punch_out_sec,
            countdown_sec: f64::from(panel.prefs.effective_countdown_sec()),
            input_latency_sec,
        }
    }
}

/// A validated punch-in start: everything the app needs to sync the
/// transport and the panel, with no transport/backend touched here.
#[derive(Debug, Clone, PartialEq)]
pub struct PunchInStartPlan {
    /// Web-faithful record plan ([`resolve_record_plan`] geometry,
    /// with a punched `record_end_sec` additionally clamped to the
    /// timeline end -- the [`punch_plan`] bound).
    pub record_plan: RecordPlan,
    /// Panel/countdown plan installed in the `Countdown` state and
    /// the [`PunchCrossingTracker`].
    pub punch_plan: PunchPlan,
    /// Millisecond timings ([`plan_timings`]): count-in length and
    /// punched auto-stop delay from recording start.
    pub timings: PlanTimings,
    /// Transport seek target before the count-in (`play_from`:
    /// `pre_roll` before the record start, clamped at `0`).
    pub seek_to_sec: f64,
    /// Delay after the seek before transport Play, ms (`0` unless
    /// the record start is closer to `0` than the pre-roll, the
    /// wait-at-0 case of [`resolve_record_plan`]).
    pub play_after_delay_ms: u64,
    /// Playhead to restore on cancel/fail (web `originalPlayhead`):
    /// the sanitized playhead at request time.
    pub original_playhead_sec: f64,
    /// Where the finished take is placed: the record start moved
    /// earlier by the capped input latency
    /// ([`take_timeline_start`]), never before `0`.
    pub placement_start_sec: f64,
}

impl PunchInStartPlan {
    /// Whether this take is bounded by punch-Out.
    pub fn is_punched(&self) -> bool {
        self.record_plan.punched
    }
}

/// Validate a punch-in start and compute its transport-sync plan.
/// Pure: no transport, device, clock, or panel is touched; on `Err`
/// nothing anywhere has changed.
///
/// Refusals, checked in this order (first match wins):
///
/// 1. [`PunchInRefusal::NoTimeline`] -- `timeline_duration_sec`
///    non-finite or `<= 0.0`.
/// 2. [`PunchInRefusal::PlaybackNotPlaying`] -- `playback_playing`
///    is `false`.
/// 3. [`PunchInRefusal::InvalidPlayhead`] -- non-finite playhead. A
///    finite negative playhead sanitizes to `0.0`.
/// 4. [`PunchInRefusal::PlayheadBeyondTimeline`] -- sanitized
///    playhead at/after the timeline end. (A playhead at/after
///    punch-Out but inside the timeline is NOT refused: like the
///    web, the plan seeks back to `play_from` and replays into the
///    punch.)
/// 5. [`PunchInRefusal::InvalidPunchRange`] -- punch requested but
///    the marks are missing/non-finite/inverted/shorter than
///    [`MIN_PUNCH_SECONDS`], or clamping Out to the timeline end
///    shrinks the range below that minimum.
///
/// On `Ok`: unpunched takes record from the playhead until the user
/// stops; punched takes record `[In, Out)` with Out clamped to the
/// timeline end, start at In, and auto-stop at Out. Geometry is
/// [`resolve_record_plan`]'s (playback starts `pre_roll` before the
/// start, waiting at `0` when that would be negative) and placement
/// is [`take_timeline_start`] on the record start.
pub fn plan_punch_in_start(
    request: &PunchInRequest,
) -> Result<PunchInStartPlan, PunchInRefusal> {
    if !request.timeline_duration_sec.is_finite() || request.timeline_duration_sec <= 0.0 {
        return Err(PunchInRefusal::NoTimeline);
    }
    let timeline_duration_sec = request.timeline_duration_sec;
    if !request.playback_playing {
        return Err(PunchInRefusal::PlaybackNotPlaying);
    }
    if !request.playhead_sec.is_finite() {
        return Err(PunchInRefusal::InvalidPlayhead);
    }
    let playhead_sec = sanitize_seconds(request.playhead_sec);
    if playhead_sec >= timeline_duration_sec {
        return Err(PunchInRefusal::PlayheadBeyondTimeline);
    }

    let (record_start_sec, record_end_sec, punch_plan) = if request.punch_enabled {
        let (mark_in_sec, mark_out_sec) = match (request.punch_in_sec, request.punch_out_sec) {
            (Some(mark_in_sec), Some(mark_out_sec)) => (mark_in_sec, mark_out_sec),
            _ => return Err(PunchInRefusal::InvalidPunchRange),
        };
        if punch_marks_range(mark_in_sec, mark_out_sec).is_none() {
            return Err(PunchInRefusal::InvalidPunchRange);
        }
        let plan = punch_plan(
            playhead_sec,
            Some(mark_in_sec),
            Some(mark_out_sec),
            timeline_duration_sec,
        );
        // `punch_plan` falls back to unpunched when the clamped
        // range is too short (e.g. Out past the timeline end
        // clamped to within MIN_PUNCH_SECONDS of In); for an
        // explicit punch request that fallback is a refusal, not a
        // silent unpunched take.
        if !plan.is_punched() {
            return Err(PunchInRefusal::InvalidPunchRange);
        }
        let record_end_sec = plan.stop_at_sec;
        (plan.record_from_sec, record_end_sec, plan)
    } else {
        (
            playhead_sec,
            None,
            PunchPlan {
                record_from_sec: playhead_sec,
                stop_at_sec: None,
            },
        )
    };

    // `resolve_record_plan` geometry, with the punched start/end
    // already sanitized/clamped above (its own marks-only range is
    // the unclamped one, so build the plan from the clamped pair).
    let pre_roll_sec = clamp_pre_roll(request.countdown_sec);
    let play_from_sec = (record_start_sec - pre_roll_sec).max(0.0);
    let record_plan = RecordPlan {
        punched: record_end_sec.is_some(),
        record_start_sec,
        record_end_sec,
        pre_roll_sec,
        play_from_sec,
        play_delay_sec: (pre_roll_sec - (record_start_sec - play_from_sec)).max(0.0),
    };
    let timings = plan_timings(&record_plan);
    Ok(PunchInStartPlan {
        placement_start_sec: take_timeline_start(record_start_sec, request.input_latency_sec),
        play_after_delay_ms: (record_plan.play_delay_sec * 1000.0).round() as u64,
        seek_to_sec: play_from_sec,
        original_playhead_sec: playhead_sec,
        record_plan,
        punch_plan,
        timings,
    })
}

/// One frame's punch-in decision from [`punch_in_playhead_action`]:
/// what the app should do about the take on this playhead sample.
/// The lifecycle state itself is never changed by the sync -- the
/// app dispatches the existing Stop/BeginSaving (auto-stop), Tick
/// (countdown expiry), or Cancel/Fail (refusal) paths, exactly as
/// with [`VoiceoverPanelState::observe_playhead`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PunchInPlayheadAction {
    /// No punch-in take is syncing (idle/monitoring/saving/recorded/
    /// error): samples are ignored in every transport state.
    NoOp,
    /// Counting down and the playhead has not reached the record
    /// start yet. Keep counting (the `Tick` clock owns expiry).
    WaitForPunchIn,
    /// Counting down and the playhead reached the record start
    /// (inside the punch, when punched): recording may begin. The
    /// panel's `Tick` transition is the usual driver; integrations
    /// without a tick clock may start capture on this action.
    BeginRecording,
    /// Recording and the playhead is before punch-Out / the timeline
    /// end: keep capturing.
    KeepRecording,
    /// Recording (or a countdown frame that jumped over the whole
    /// punch / past the timeline end): stop the take now -- the app
    /// runs its normal stop/save/place flow. Punch-Out wins over
    /// `BeginRecording` on a jump-over frame, mirroring
    /// [`PunchCrossingTracker`].
    AutoStop,
    /// This sample cannot honestly continue the take (see
    /// [`PunchInRefusal`]): the app should cancel the backend,
    /// restore `original_playhead_sec`, and fail/cancel the panel
    /// with the refusal's message instead of capturing on.
    Refused(PunchInRefusal),
}

impl PunchInPlayheadAction {
    /// Whether this action is [`Self::AutoStop`].
    pub fn is_auto_stop(&self) -> bool {
        matches!(self, Self::AutoStop)
    }

    /// The refusal behind this action, when it is [`Self::Refused`].
    pub fn refusal(&self) -> Option<PunchInRefusal> {
        match self {
            Self::Refused(refusal) => Some(*refusal),
            _ => None,
        }
    }
}

/// Per-frame playhead sync for a punch-in take: map (`state`, active
/// `plan`, this frame's playhead/playback/timeline) to a
/// [`PunchInPlayheadAction`]. Pure and stateless (no edge detection
/// -- that stays with [`PunchCrossingTracker`]); the same inputs
/// always yield the same action.
///
/// Rules, in order:
///
/// - `Idle`/`Monitoring`/`Saving`/`Recorded`/`Error` -> `NoOp`,
///   whatever the transport does (a finished take survives a late
///   sync, like `Fail` from `Recorded`).
/// - In `Countdown`/`Recording`: a non-finite playhead ->
///   `Refused(InvalidPlayhead)`; playback not playing ->
///   `Refused(PlaybackStopped)` (checked before auto-stop, so a
///   paused transport past punch-Out refuses rather than saving a
///   take whose playhead stopped moving); no finite positive
///   timeline -> `Refused(NoTimeline)`.
/// - Playhead at/after the timeline end -> `AutoStop` (punched or
///   not); playhead at/after a punched plan's `stop_at_sec` ->
///   `AutoStop` (the jump-over-the-whole-punch frame included).
/// - `Countdown`: playhead at/after `record_from_sec` ->
///   `BeginRecording`, else `WaitForPunchIn`. `Recording` ->
///   `KeepRecording`.
///
/// `plan` is the take's plan when the caller has one (the panel
/// passes the `Countdown` state's plan, or the installed
/// [`PunchCrossingTracker`] plan while `Recording` -- the
/// `Recording` state itself carries no plan). With `None`: a
/// `Countdown` uses its embedded plan; a `Recording` is treated as
/// unpunched (records until stopped or the timeline end).
pub fn punch_in_playhead_action(
    state: &VoiceoverState,
    plan: Option<&PunchPlan>,
    playhead_sec: f64,
    playback_playing: bool,
    timeline_duration_sec: f64,
) -> PunchInPlayheadAction {
    let state = state.sanitized();
    if !matches!(
        state,
        VoiceoverState::Countdown { .. } | VoiceoverState::Recording { .. }
    ) {
        return PunchInPlayheadAction::NoOp;
    }
    if !playhead_sec.is_finite() {
        return PunchInPlayheadAction::Refused(PunchInRefusal::InvalidPlayhead);
    }
    if !playback_playing {
        return PunchInPlayheadAction::Refused(PunchInRefusal::PlaybackStopped);
    }
    if !timeline_duration_sec.is_finite() || timeline_duration_sec <= 0.0 {
        return PunchInPlayheadAction::Refused(PunchInRefusal::NoTimeline);
    }
    let playhead_sec = sanitize_seconds(playhead_sec);
    let plan = match plan {
        Some(plan) => plan.sanitized(),
        None => match &state {
            VoiceoverState::Countdown { plan, .. } => plan.sanitized(),
            _ => PunchPlan {
                record_from_sec: playhead_sec,
                stop_at_sec: None,
            },
        },
    };
    if playhead_sec >= timeline_duration_sec {
        return PunchInPlayheadAction::AutoStop;
    }
    if let Some(stop_at_sec) = plan.stop_at_sec {
        if playhead_sec >= stop_at_sec {
            return PunchInPlayheadAction::AutoStop;
        }
    }
    match state {
        VoiceoverState::Countdown { .. } => {
            if playhead_sec >= plan.record_from_sec {
                PunchInPlayheadAction::BeginRecording
            } else {
                PunchInPlayheadAction::WaitForPunchIn
            }
        }
        _ => PunchInPlayheadAction::KeepRecording,
    }
}

// ---------------------------------------------------------------------------
// Typed capture errors + backend trait (real backend is a later wave)
// ---------------------------------------------------------------------------

/// Typed voiceover capture failure. `code()` is the stable native
/// machine code; `web_error_kind()` maps onto the web recorder's
/// `VoiceOverErrorKind` (`unsupported | blocked | denied | no-device |
/// failed`, `voiceover-recorder.ts:26`) where one exists. Display
/// strings mirror the web copy where applicable.
#[derive(Debug, Clone, PartialEq)]
pub enum VoiceoverError {
    /// No capture backend is wired yet (see [`NotWiredBackend`]).
    CaptureNotWired,
    /// Microphone permission denied (web kind `denied`).
    PermissionDenied,
    /// The named/chosen device is unavailable or busy; message says why
    /// (web kind `no-device`, e.g. "in use by another application").
    DeviceUnavailable(String),
    /// No input device exists at all (web kind `no-device`).
    NoDevice,
    /// Generic I/O or backend failure (web kind `failed`).
    Io(String),
    /// The requested capture/transition is not valid in the current
    /// phase (double-start, stop with no take, ...).
    InvalidTransition(String),
}

impl VoiceoverError {
    /// Stable native machine code for logging/UI branching.
    pub fn code(&self) -> &'static str {
        match self {
            Self::CaptureNotWired => "capture-not-wired",
            Self::PermissionDenied => "denied",
            Self::DeviceUnavailable(_) | Self::NoDevice => "no-device",
            Self::Io(_) => "failed",
            Self::InvalidTransition(_) => "invalid-transition",
        }
    }

    /// The web recorder error kind this maps to (`unsupported` for the
    /// not-wired placeholder, `failed` for invalid transitions, which
    /// have no web counterpart).
    pub fn web_error_kind(&self) -> &'static str {
        match self {
            Self::CaptureNotWired => "unsupported",
            Self::PermissionDenied => "denied",
            Self::DeviceUnavailable(_) | Self::NoDevice => "no-device",
            Self::Io(_) | Self::InvalidTransition(_) => "failed",
        }
    }

    /// Map a web/platform error name (`DOMException.name` from
    /// `getUserMedia`, `voiceover-recorder.ts:244-258`) onto a native
    /// error. Integrator helper for whichever backend lands.
    pub fn from_web_error_name(name: &str, message: &str) -> Self {
        match name {
            "NotAllowedError" | "SecurityError" => Self::PermissionDenied,
            "NotFoundError" => Self::NoDevice,
            "NotReadableError" | "OverconstrainedError" | "AbortError" => {
                Self::DeviceUnavailable(message.to_string())
            }
            _ => Self::Io(message.to_string()),
        }
    }
}

impl fmt::Display for VoiceoverError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::CaptureNotWired => write!(f, "{}", CAPTURE_NOT_WIRED_ERROR),
            Self::PermissionDenied => write!(
                f,
                "Microphone access was denied. Allow it for this site \
                 (or in your system privacy settings) and try again."
            ),
            Self::DeviceUnavailable(message) => {
                if message.trim().is_empty() {
                    write!(f, "The microphone is in use by another application.")
                } else {
                    write!(f, "{message}")
                }
            }
            Self::NoDevice => write!(f, "No microphone was found."),
            Self::Io(message) => {
                if message.trim().is_empty() {
                    write!(f, "Could not start microphone recording.")
                } else {
                    write!(f, "{message}")
                }
            }
            Self::InvalidTransition(message) => {
                if message.trim().is_empty() {
                    write!(f, "Invalid voiceover transition.")
                } else {
                    write!(f, "Invalid voiceover transition: {message}")
                }
            }
        }
    }
}

impl std::error::Error for VoiceoverError {}

impl From<std::io::Error> for VoiceoverError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error.to_string())
    }
}

/// One finished take as produced by a capture backend (and as listed
/// by the panel). `path` is the written file as a string so the
/// backend trait stays storage-agnostic; `device` is the input that
/// captured it (`None` = system default).
#[derive(Debug, Clone, PartialEq)]
pub struct RecordedTake {
    /// Written take file.
    pub path: String,
    /// Take length in seconds.
    pub duration_sec: f64,
    /// Input device that captured it; `None` = system default.
    pub device: Option<String>,
}

impl RecordedTake {
    /// Sanitizing constructor (duration cleaned via the module
    /// convention; blank device becomes `None`).
    pub fn new(
        path: impl Into<String>,
        duration_sec: f64,
        device: Option<String>,
    ) -> Self {
        Self {
            path: path.into(),
            duration_sec: sanitize_seconds(duration_sec),
            device: device.and_then(|name| {
                let trimmed = name.trim().to_string();
                if trimmed.is_empty() {
                    None
                } else {
                    Some(trimmed)
                }
            }),
        }
    }
}

// ---------------------------------------------------------------------------
// Take -> timeline placement (pure helper; app clip creation follow-up)
//
// Geometry core for placing a finished [`RecordedTake`] on the timeline:
// where the clip starts, how long it runs, and where it starts reading
// the take file. [`RecordedTake`] carries `path`, `duration_sec`, and
// `device` only (no sample-rate or timeline fields), so placement is
// purely a function of the take duration in seconds; `path`/`device`
// stay app concerns (media reference / attribution). The cpal backend
// is wired, but nothing placed a take on the timeline yet -- this
// helper is that missing pure core, and creating the actual clip is
// the app follow-up documented on [`placement_for_take`].
// ---------------------------------------------------------------------------

/// Where a finished take lands on the timeline, in seconds: clip
/// start, clip length, and the offset into the take source where the
/// clip starts reading. Produced by [`placement_for_take`] /
/// [`placement_for_take_with_settings`]; every field is finite and
/// `>= 0.0`, with `duration_sec > 0.0`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TakePlacement {
    /// Timeline time the clip starts at.
    pub start_sec: f64,
    /// Clip length on the timeline: the take duration truncated to
    /// the punch length and/or the remaining timeline (see
    /// [`placement_for_take`]).
    pub duration_sec: f64,
    /// Offset into the take source where the clip starts reading.
    /// Always `0.0` for now: truncation cuts the take's tail, it
    /// never skips the take's head.
    pub source_in_sec: f64,
}

/// Pure take -> timeline placement: the geometry of the clip a
/// finished take becomes, without creating any clip or track.
///
/// Rules, in order:
///
/// - The take must be usable: non-finite or `<= 0.0`
///   `take_duration_sec` (NaN / +/-infinity / zero / negative) yields
///   `None` -- there is nothing to place.
/// - Punch: with `Some((punch_in, punch_out))` the clip starts at
///   `punch_in` clamped to `>= 0.0` and runs at most the punch
///   length (`punch_out` minus that clamped In); the playhead is not consulted
///   (even a non-finite one). A punch with a non-finite mark, or
///   with Out at/before the clamped In, is malformed and yields
///   `None` rather than silently falling back.
///
///   Contrast [`placement_for_take_with_settings`], which collapses
///   an invalid enabled [`PunchSettings`] range to `None` via
///   [`PunchSettings::range`] and therefore falls back to the
///   playhead: a direct `Some(..)` here is an explicit assertion
///   that a punch range exists.
/// - No punch (`None`): the clip starts at `playhead_sec` clamped to
///   `>= 0.0`; a non-finite playhead yields `None`.
/// - Timeline bound: a finite, positive `timeline_duration_sec`
///   bounds the clip -- a start at/after it yields `None`, and the
///   length is clamped to the remaining timeline. A
///   non-finite or `<= 0.0` timeline duration means **unbounded**
///   (no end clamp, no start check), the same sentinel
///   [`punch_plan`] uses for an unknown duration.
/// - Length is `min(take, punch_len?, remaining?)` and
///   `source_in_sec` is always `0.0`. There is no
///   [`MIN_PUNCH_SECONDS`] gate (this is post-recording geometry,
///   not a record plan -- any positive punch length counts) and no
///   latency compensation (see [`take_timeline_start`] if the app
///   wants to shift the start); overlap/track choice is the app's
///   via [`choose_take_track`].
///
/// App follow-up (not wired here): after `stop_recording` returns
/// the [`RecordedTake`], create the clip at this placement on the
/// selected/first audio track:
///
/// ```ignore
/// // app.rs, after stop_recording(...) returns the RecordedTake:
/// let timeline_len = self.transport.duration_sec;
/// if let Some(placement) = voiceover::placement_for_take_with_settings(
///     take.duration_sec,
///     &self.voiceover.punch,
///     self.transport.playhead_sec,
///     timeline_len,
/// ) {
///     // Selected/first audio track: choose_take_track prefers the
///     // selected track, then falls back to the last audio track;
///     // None means create a new Voice Over track app-side first
///     // (voiceover::VOICE_OVER_TRACK_NAME).
///     if let Some(track_idx) = voiceover::choose_take_track(
///         &track_is_audio, // app-owned per-track audio mask
///         preferred_track, // selected track, if any
///         None,
///     ) {
///         self.timeline_clips.push(timeline::TimelineClip::new(
///             track_idx,
///             placement.start_sec as f32,
///             placement.duration_sec as f32,
///             voiceover::take_file_name(
///                 voiceover::next_take_number(&self.voiceover.takes),
///                 "wav",
///             ),
///             color_for_kind(inspector::ClipKind::Audio),
///         ));
///         // Mirror into the project model + ClipMediaRef { path:
///         // Some(take.path), .. } as add_pool_item does, honouring
///         // placement.source_in_sec as the clip's source in-point;
///         // grow the transport duration if the clip runs past it.
///     }
/// }
/// // None: empty/invalid take, malformed punch, or start at/after
/// // the timeline end -- surface it instead of creating a clip.
/// ```
pub fn placement_for_take(
    take_duration_sec: f64,
    punch: Option<PunchRange>,
    playhead_sec: f64,
    timeline_duration_sec: f64,
) -> Option<TakePlacement> {
    if !take_duration_sec.is_finite() || take_duration_sec <= 0.0 {
        return None;
    }
    // Finite positive timeline = bounded end; anything else is the
    // documented unbounded sentinel (no clamp, no start check).
    let timeline_end = if timeline_duration_sec.is_finite() && timeline_duration_sec > 0.0 {
        Some(timeline_duration_sec)
    } else {
        None
    };

    let (start_sec, punch_len_sec) = match punch {
        Some((punch_in_sec, punch_out_sec)) => {
            if !punch_in_sec.is_finite() || !punch_out_sec.is_finite() {
                return None;
            }
            let start_sec = punch_in_sec.max(0.0);
            if punch_out_sec <= start_sec {
                return None;
            }
            (start_sec, Some(punch_out_sec - start_sec))
        }
        None => {
            if !playhead_sec.is_finite() {
                return None;
            }
            (playhead_sec.max(0.0), None)
        }
    };

    if let Some(end_sec) = timeline_end {
        if start_sec >= end_sec {
            return None;
        }
    }

    let mut duration_sec = take_duration_sec;
    if let Some(punch_len_sec) = punch_len_sec {
        duration_sec = duration_sec.min(punch_len_sec);
    }
    if let Some(end_sec) = timeline_end {
        duration_sec = duration_sec.min(end_sec - start_sec);
    }
    // Unreachable given the guards above except for float
    // underflow of a positive remaining/punch span to 0.0.
    if duration_sec.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) {
        return None;
    }

    Some(TakePlacement {
        start_sec,
        duration_sec,
        source_in_sec: 0.0,
    })
}

/// [`placement_for_take`] driven by the panel's [`PunchSettings`]
/// (T1671): an enabled settings range ([`PunchSettings::range`],
/// which sanitizes the marks) places the take at punch-In; a
/// disabled gate -- or an enabled-but-invalid range, which
/// `range()` reports as `None` -- places it at the playhead.
pub fn placement_for_take_with_settings(
    take_duration_sec: f64,
    settings: &PunchSettings,
    playhead_sec: f64,
    timeline_duration_sec: f64,
) -> Option<TakePlacement> {
    let punch = if settings.enabled {
        settings.range()
    } else {
        None
    };
    placement_for_take(
        take_duration_sec,
        punch,
        playhead_sec,
        timeline_duration_sec,
    )
}

/// File-backed composition (T1985): the take duration is read from the
/// WAV file at `path` via [`wav_duration_sec`] (streaming header parse),
/// then placed by [`placement_for_take`]. A [`wav_duration_sec`] failure
/// propagates unchanged as `Err(..)` naming `path` (open failure, not
/// RIFF/WAVE, missing/truncated chunks, ...); a readable but unplaceable
/// take (e.g. a zero-length `data` chunk, or a start at/after a bounded
/// timeline end) is `Ok(None)`, exactly as [`placement_for_take`] reports.
pub fn placement_for_take_file(
    path: &Path,
    punch: Option<PunchRange>,
    playhead_sec: f64,
    timeline_duration_sec: f64,
) -> Result<Option<TakePlacement>, String> {
    let take_duration_sec = wav_duration_sec(path)?;
    Ok(placement_for_take(
        take_duration_sec,
        punch,
        playhead_sec,
        timeline_duration_sec,
    ))
}

/// [`placement_for_take_file`] driven by the panel's [`PunchSettings`]:
/// the WAV duration from [`wav_duration_sec`] (errors propagate naming
/// `path`) is placed via [`placement_for_take_with_settings`].
pub fn placement_for_take_file_with_settings(
    path: &Path,
    settings: &PunchSettings,
    playhead_sec: f64,
    timeline_duration_sec: f64,
) -> Result<Option<TakePlacement>, String> {
    let take_duration_sec = wav_duration_sec(path)?;
    Ok(placement_for_take_with_settings(
        take_duration_sec,
        settings,
        playhead_sec,
        timeline_duration_sec,
    ))
}

// ---------------------------------------------------------------------------
// Silence trim (T1771): pure bounds/duration/ratio helpers over f32
// samples. These only locate/score the non-silent span of a take --
// slicing a buffer/file or shifting a placed clip by the trimmed head
// (first / sample_rate) stays an app/integrator follow-up, like the
// clip creation in [`placement_for_take`].
// ---------------------------------------------------------------------------

/// Clean a silence threshold: a finite positive value is kept verbatim;
/// `0.0`/`-0.0`, negatives, NaN, and +/-infinity all become `0.0`.
fn sanitize_silence_threshold(threshold: f32) -> f32 {
    if threshold.is_finite() && threshold > 0.0 {
        threshold
    } else {
        0.0
    }
}

/// Inclusive first/last non-silent sample indices `(first, last)`
/// as produced by [`trim_silence_bounds`] and consumed by
/// [`trimmed_duration_sec`].
pub type TrimSilenceBounds = (usize, usize);

/// First/last inclusive indices of the non-silent span in `samples`:
/// the first and last sample with `|s| >= threshold` after sanitizing
/// the threshold (see `sanitize_silence_threshold`: non-finite or
/// negative -> `0.0`). The trimmed audio is therefore
/// `&samples[first..=last]`.
///
/// Rules:
///
/// - Magnitude is absolute, so negative samples count exactly like
///   positive ones, and a sample exactly at the threshold counts
///   (`|s| == threshold` is non-silent).
/// - A NaN sample is **silent by definition**: every comparison with
///   NaN is false, so `NaN.abs() >= threshold` never holds (not even
///   for a sanitized `0.0` threshold) and NaN never sets a bound.
///   (Infinite samples are the opposite: their magnitude passes any
///   sanitized threshold.)
/// - With a sanitized threshold of `0.0` every finite sample passes
///   `|s| >= 0.0` -- including `0.0`/`-0.0` silence -- so a non-empty
///   all-finite buffer returns `(0, len - 1)`; this is the direct
///   consequence of the documented sanitize rule, not a special case.
/// - Empty input, or no non-silent sample (all below threshold / NaN),
///   yields `None`. A single non-silent sample yields `(i, i)`.
pub fn trim_silence_bounds(samples: &[f32], threshold: f32) -> Option<TrimSilenceBounds> {
    let threshold = sanitize_silence_threshold(threshold);
    let first = samples.iter().position(|&sample| sample.abs() >= threshold)?;
    let last = samples.iter().rposition(|&sample| sample.abs() >= threshold)?;
    Some((first, last))
}

/// Duration in seconds of the inclusive trimmed span `bounds` (as
/// produced by [`trim_silence_bounds`]) at `sample_rate`: the span
/// holds `last - first + 1` samples, so a single-sample span lasts
/// `1 / sample_rate` seconds.
///
/// Defensive bounds handling: `last` is clamped to
/// `samples_len - 1`, so bounds read from a longer/staler buffer
/// cannot inflate the duration. `None` bounds, a `0` sample rate, an
/// empty buffer (`samples_len == 0`, or `first >= samples_len`), and
/// an inverted span (`last < first`) all yield `0.0`.
pub fn trimmed_duration_sec(
    samples_len: usize,
    sample_rate: u32,
    bounds: Option<TrimSilenceBounds>,
) -> f64 {
    if sample_rate == 0 || samples_len == 0 {
        return 0.0;
    }
    let Some((first, last)) = bounds else {
        return 0.0;
    };
    if first >= samples_len || last < first {
        return 0.0;
    }
    let last = last.min(samples_len - 1);
    ((last - first + 1) as f64) / (sample_rate as f64)
}

/// Fraction of `samples` that are silent under `threshold` (sanitized
/// like [`trim_silence_bounds`]): a sample is silent when it is not
/// audible, i.e. `!(|s| >= threshold)`. By that definition a NaN
/// sample counts as silent (all NaN comparisons are false) and a
/// sample exactly at the threshold counts as non-silent.
///
/// Empty input yields `0.0` (defined, not `1.0`): there is no span to
/// be silent. With a sanitized threshold of `0.0` only NaN samples
/// count as silent, so an all-finite buffer yields `0.0`.
pub fn silence_ratio(samples: &[f32], threshold: f32) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let threshold = sanitize_silence_threshold(threshold);
    let silent = samples
        .iter()
        .filter(|&&sample| !matches!(sample.abs().partial_cmp(&threshold), Some(std::cmp::Ordering::Greater | std::cmp::Ordering::Equal)))
        .count();
    (silent as f32) / (samples.len() as f32)
}

// ---------------------------------------------------------------------------
// WAV take duration (T1906): RIFF header parser for take files on disk
//
// [`RecordedTake::duration_sec`] is the duration reported while recording
// (frames written / sample rate); this is the pure file/header counterpart
// for when only the finished take file is at hand -- listing or importing
// takes, or cross-checking the reported value against what is on disk.
// Duration is `data_bytes / (sample_rate * channels * bits_per_sample / 8)`
// (the `data` chunk size divided by the `fmt ` chunk's byte rate), computed
// in `f64` throughout so no integer division truncates it.
// ---------------------------------------------------------------------------

/// Sample-format fields this parser needs from a `fmt ` chunk.
struct WavFmtChunk {
    sample_rate: u32,
    channels: u16,
    bits_per_sample: u16,
}

fn wav_duration_from_parts(fmt: &WavFmtChunk, data_bytes: u64) -> Result<f64, String> {
    if fmt.sample_rate == 0 {
        return Err("zero sample rate in fmt chunk".to_string());
    }
    if fmt.channels == 0 {
        return Err("zero channels in fmt chunk".to_string());
    }
    if fmt.bits_per_sample == 0 {
        return Err("zero bits per sample in fmt chunk".to_string());
    }
    let bytes_per_second =
        fmt.sample_rate as f64 * fmt.channels as f64 * fmt.bits_per_sample as f64 / 8.0;
    Ok(data_bytes as f64 / bytes_per_second)
}

/// Core chunk walk shared by [`wav_duration_sec`] (a `File`) and
/// [`wav_duration_sec_from_bytes`] (a `Cursor` over the slice): walks RIFF
/// subchunks by seeking, reads only chunk headers and the first 16 `fmt `
/// bytes, and returns as soon as both `fmt ` and `data` sizes are known
/// (in either order). The declared RIFF total size is not trusted -- the
/// walk is bounded by the actual stream length, which is also what makes
/// a chunk whose declared size runs past the end a truncation error.
fn wav_duration_sec_from_reader<R: Read + Seek>(reader: &mut R) -> Result<f64, String> {
    let len = reader
        .seek(SeekFrom::End(0))
        .map_err(|error| format!("failed to seek to end of WAV stream: {error}"))?;
    reader.seek(SeekFrom::Start(0)).map_err(|error| {
        format!("failed to seek to start of WAV stream: {error}")
    })?;
    if len < 12 {
        return Err(format!(
            "truncated WAV header: expected at least 12 bytes, found {len}"
        ));
    }
    let mut header = [0u8; 12];
    reader.read_exact(&mut header).map_err(|error| {
        format!("truncated WAV header: failed to read the 12-byte RIFF header: {error}")
    })?;
    if &header[0..4] != b"RIFF" {
        return Err(format!(
            "not a RIFF file (found {:?})",
            String::from_utf8_lossy(&header[0..4])
        ));
    }
    if &header[8..12] != b"WAVE" {
        return Err(format!(
            "not a WAVE file (found {:?})",
            String::from_utf8_lossy(&header[8..12])
        ));
    }

    let mut fmt: Option<WavFmtChunk> = None;
    let mut data_bytes: Option<u64> = None;
    let mut offset: u64 = 12;
    while offset + 8 <= len {
        reader
            .seek(SeekFrom::Start(offset))
            .map_err(|error| format!("failed to seek to chunk at byte {offset}: {error}"))?;
        let mut chunk_header = [0u8; 8];
        reader.read_exact(&mut chunk_header).map_err(|error| {
            format!("truncated chunk header at byte {offset}: {error}")
        })?;
        let chunk_size = u32::from_le_bytes([
            chunk_header[4],
            chunk_header[5],
            chunk_header[6],
            chunk_header[7],
        ]) as u64;
        let payload_start = offset + 8;
        let Some(payload_end) = payload_start.checked_add(chunk_size) else {
            return Err(format!(
                "truncated chunk {:?} at byte {offset}: declared size {chunk_size} overflows the stream",
                String::from_utf8_lossy(&chunk_header[0..4])
            ));
        };
        if payload_end > len {
            return Err(format!(
                "truncated chunk {:?} at byte {offset}: declared {chunk_size} payload bytes but only {} remain",
                String::from_utf8_lossy(&chunk_header[0..4]),
                len - payload_start
            ));
        }
        if &chunk_header[0..4] == b"fmt " && fmt.is_none() {
            if chunk_size < 16 {
                return Err(format!(
                    "truncated fmt chunk at byte {offset}: size {chunk_size} is less than the 16-byte PCM fmt chunk"
                ));
            }
            reader.seek(SeekFrom::Start(payload_start)).map_err(|error| {
                format!("failed to seek to fmt chunk at byte {payload_start}: {error}")
            })?;
            let mut fmt_bytes = [0u8; 16];
            reader.read_exact(&mut fmt_bytes).map_err(|error| {
                format!("truncated fmt chunk at byte {offset}: {error}")
            })?;
            // PCM fmt layout: audio_format (0..2), channels (2..4),
            // sample_rate (4..8), byte_rate (8..12), block_align (12..14),
            // bits_per_sample (14..16). Any fmt extension bytes past the
            // first 16 are skipped by the chunk walk below.
            fmt = Some(WavFmtChunk {
                channels: u16::from_le_bytes([fmt_bytes[2], fmt_bytes[3]]),
                sample_rate: u32::from_le_bytes([
                    fmt_bytes[4],
                    fmt_bytes[5],
                    fmt_bytes[6],
                    fmt_bytes[7],
                ]),
                bits_per_sample: u16::from_le_bytes([fmt_bytes[14], fmt_bytes[15]]),
            });
            if let (Some(fmt_chunk), Some(data)) = (&fmt, data_bytes) {
                return wav_duration_from_parts(fmt_chunk, data);
            }
        } else if &chunk_header[0..4] == b"data" && data_bytes.is_none() {
            data_bytes = Some(chunk_size);
            if let Some(fmt_chunk) = &fmt {
                return wav_duration_from_parts(fmt_chunk, chunk_size);
            }
        }
        // Chunks are word-aligned: an odd-sized payload is followed by
        // one pad byte, which the next chunk starts after.
        offset = payload_end + (chunk_size % 2);
    }
    if offset < len {
        return Err(format!(
            "truncated chunk header at byte {offset}: only {} of 8 header bytes remain",
            len - offset
        ));
    }
    let Some(fmt_chunk) = &fmt else {
        return Err("missing fmt chunk".to_string());
    };
    let Some(data) = data_bytes else {
        return Err("missing data chunk".to_string());
    };
    wav_duration_from_parts(fmt_chunk, data)
}

/// Duration in seconds of the WAV take at `path`, parsed from its RIFF
/// header: the `fmt ` chunk's sample rate / channels / bits-per-sample and
/// the `data` chunk size give
/// `data_bytes / (sample_rate * channels * bits_per_sample / 8)`.
///
/// Streaming: the file is chunk-walked with `Seek`, so audio payloads --
/// including the usually-large `data` chunk -- are skipped by seeking
/// rather than read, and only the 12-byte RIFF header, each 8-byte chunk
/// header, and the first 16 `fmt ` bytes ever enter memory. A take of any
/// size therefore costs O(chunk count), not O(file size). (Use
/// [`wav_duration_sec_from_bytes`] only for buffers already in memory,
/// e.g. tests; never load a whole take just to measure it.)
///
/// Errors name `path` and cover: open failure, not `RIFF`/`WAVE`, a
/// missing `fmt `/`data` chunk, zero sample rate / channels /
/// bits-per-sample in the `fmt ` chunk, and any truncated header or chunk
/// (including a chunk whose declared size runs past the end of the file).
pub fn wav_duration_sec(path: &Path) -> Result<f64, String> {
    let mut file = File::open(path)
        .map_err(|error| format!("{}: failed to open WAV file: {error}", path.display()))?;
    wav_duration_sec_from_reader(&mut file)
        .map_err(|error| format!("{}: {error}", path.display()))
}

/// In-memory sibling of [`wav_duration_sec`]: the same RIFF chunk walk over
/// a byte slice (via a `Cursor`, so the walk still seeks instead of copying
/// payloads). Intended for tests and small/already-loaded buffers; for
/// take files on disk prefer [`wav_duration_sec`], which never loads the
/// audio payload into memory. Error messages match the file variant minus
/// the path prefix.
pub fn wav_duration_sec_from_bytes(bytes: &[u8]) -> Result<f64, String> {
    let mut cursor = Cursor::new(bytes);
    wav_duration_sec_from_reader(&mut cursor)
}

// ---------------------------------------------------------------------------
// Level in dBFS (T1837): pure peak/RMS conversions for meter UI. These
// are distinct from the linear helpers above/below ([`peak_level`] over
// u8 samples and `rms_level_f32`, both clamped to `0.0..=1.0`): the
// dBFS results are unclamped, so a sample above full scale (`|s| > 1.0`)
// yields a positive dBFS value. Use [`level_dbfs_to_display`] to map a
// dBFS value onto a meter range.
// ---------------------------------------------------------------------------

/// Convert a linear amplitude to decibels full-scale (`20 * log10`).
/// An amplitude of `0.0` (or below, or NaN, defensively) is silence and
/// yields `f32::NEG_INFINITY`; an infinite amplitude yields
/// `f32::INFINITY`.
fn amplitude_to_dbfs(amplitude: f64) -> f32 {
    if amplitude.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) {
        return f32::NEG_INFINITY;
    }
    (20.0 * amplitude.log10()) as f32
}

/// Peak level in dBFS: `20 * log10(max |s|)` over `samples`.
///
/// Rules:
///
/// - Empty input, all-silence input (peak `0.0`), and all-NaN input
///   yield `f32::NEG_INFINITY` (there is no finite log of `0`).
/// - NaN samples are ignored: they never raise the peak and never
///   poison the result, so `[NaN, 0.5]` peaks at `0.5`.
/// - An infinite-magnitude sample yields `f32::INFINITY`
///   (`20 * log10(inf)`); magnitudes above `1.0` yield positive dBFS.
///   The result is not clamped -- see [`level_dbfs_to_display`].
pub fn peak_level_dbfs(samples: &[f32]) -> f32 {
    let mut peak = 0.0f64;
    for &sample in samples {
        let magnitude = sample.abs();
        if magnitude.is_nan() {
            continue;
        }
        if (magnitude as f64) > peak {
            peak = magnitude as f64;
        }
    }
    amplitude_to_dbfs(peak)
}

/// RMS level in dBFS: `20 * log10(sqrt(mean(s^2)))` over `samples`,
/// accumulated in `f64`.
///
/// Rules mirror [`peak_level_dbfs`]: empty input, silence, and all-NaN
/// input yield `f32::NEG_INFINITY`; NaN samples are ignored entirely
/// (excluded from both the sum of squares and the sample count, so
/// `[0.5, NaN, -0.5]` has the RMS of `[0.5, -0.5]`); an
/// infinite-magnitude sample yields `f32::INFINITY`; magnitudes above
/// full scale yield positive dBFS. The result is not clamped -- see
/// [`level_dbfs_to_display`].
pub fn rms_level_dbfs(samples: &[f32]) -> f32 {
    let mut sum_sq = 0.0f64;
    let mut count = 0u64;
    for &sample in samples {
        if sample.is_nan() {
            continue;
        }
        let value = sample as f64;
        sum_sq += value * value;
        count += 1;
    }
    if count == 0 {
        return f32::NEG_INFINITY;
    }
    amplitude_to_dbfs((sum_sq / count as f64).sqrt())
}

/// Map a dBFS value onto a meter display range, clamped to
/// `-60.0..=0.0`: values above `0.0` (at/above full scale) display as
/// `0.0`, values below `-60.0` display as `-60.0`, and values in range
/// pass through unchanged.
///
/// Non-finite inputs are defined rather than propagated (a meter must
/// never render NaN): NaN displays as resting `-60.0`,
/// `f32::NEG_INFINITY` (silence) as `-60.0`, and `f32::INFINITY` as
/// full-scale `0.0`.
pub fn level_dbfs_to_display(db: f32) -> f32 {
    if db.is_nan() {
        return -60.0;
    }
    if db == f32::INFINITY {
        return 0.0;
    }
    if db == f32::NEG_INFINITY {
        return -60.0;
    }
    db.clamp(-60.0, 0.0)
}

// ---------------------------------------------------------------------------
// Take naming / track choice / listing (T796)
//
// Deferred T657 transliterations of `takeName` / `nextTakeNumber` /
// `chooseTakeTrack` / `listVoiceOverTakes` from web
// `voiceover-logic.ts`. Adaptations, because the native shapes differ:
// `RecordedTake.path` is a file path (not a bare media name) and carries
// no track/clip/start-time, so numbering is parsed from the file stem
// and accepts both the web name and the native `...take-<n>` stem, and
// [`choose_take_track`] / [`sorted_takes`] are the simplified pure
// cores specified for the integrator (see their docs).
// ---------------------------------------------------------------------------

/// Extension used by [`take_file_name`] when the caller passes a blank
/// one. The web recorder always has a real extension (from the chosen
/// mime type, `voiceover-recorder.ts:353-354`); native WAV capture is
/// the default here.
pub const DEFAULT_TAKE_EXTENSION: &str = "wav";
/// Web take-name prefix (`voiceover-logic.ts:140`, `TAKE_NAME`).
const TAKE_NAME_PREFIX: &str = "Voice Over Take ";

/// Web `takeName` (`voiceover-logic.ts:143-145`): `"Voice Over Take {n}"`,
/// no extension (the recorder composes the file name separately, see
/// [`take_file_name`]).
pub fn take_name(number: usize) -> String {
    format!("{TAKE_NAME_PREFIX}{number}")
}

/// Web `parseTakeNumber` (`voiceover-logic.ts:148-151`), transliterated:
/// the trimmed name must match `^Voice Over Take (\d+)(?:\.\w+)?$`
/// (`voiceover-logic.ts:140`) exactly -- so a prefixed name such as
/// `"My Voice Over Take 7"` is `None` (web golden,
/// `voiceover-logic.test.ts:91-93`). Overflow also yields `None`.
pub fn parse_take_number(name: &str) -> Option<usize> {
    let rest = name.trim().strip_prefix(TAKE_NAME_PREFIX)?;
    let digits_len = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits_len == 0 {
        return None;
    }
    let (digits, suffix) = rest.split_at(digits_len);
    if !suffix.is_empty() {
        let ext = suffix.strip_prefix('.')?;
        if ext.is_empty()
            || !ext
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            return None;
        }
    }
    digits.parse::<usize>().ok()
}

/// Native fallback number parse for a file stem: a trailing
/// `take-<digits>` (case-insensitive, whole remainder digits), where
/// the character before `take` (if any) is not a letter, so
/// `"voiceover-take-10"` / `"take-1"` parse but `"intake-9"` does not.
fn native_take_number_from_stem(stem: &str) -> Option<usize> {
    let lower = stem.to_ascii_lowercase();
    let idx = lower.rfind("take-")?;
    if idx > 0 && lower.as_bytes()[idx - 1].is_ascii_alphabetic() {
        return None;
    }
    let suffix = &lower[idx + "take-".len()..];
    if suffix.is_empty() || !suffix.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    suffix.parse::<usize>().ok()
}

/// Take number carried by a take file path: the file stem (extension
/// stripped) parsed web-exactly first, then via the native
/// `take-<n>` fallback. Unparseable stems yield `None`.
fn take_number_from_path(path: &str) -> Option<usize> {
    let path = path.trim();
    if path.is_empty() {
        return None;
    }
    let stem = Path::new(path)
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or(path)
        .trim();
    parse_take_number(stem).or_else(|| native_take_number_from_stem(stem))
}

/// Next free take number, `max(existing) + 1`, default `1` (gaps are
/// not reused). Native counterpart of web `nextTakeNumber`
/// (`voiceover-logic.ts:159-166`: scan every name, `highest + 1`,
/// starting from 0), adapted to [`RecordedTake`]s: each take's file
/// stem is parsed ([`take_number_from_path`], accepting both the web
/// `"Voice Over Take <n>[.ext]"` stem and native `"...take-<n>"`
/// stems such as `"voiceover-take-10.wav"`), unparseable paths are
/// ignored, and a take numbered 0 therefore still yields 1 next.
pub fn next_take_number(existing: &[RecordedTake]) -> usize {
    existing
        .iter()
        .filter_map(|take| take_number_from_path(&take.path))
        .max()
        .unwrap_or(0)
        .saturating_add(1)
}

/// File name for take `number`: web recorder composition
/// `` `${takeName(n)}.${extension}` `` (`voiceover-recorder.ts:353-354`,
/// with `takeName` at `voiceover-logic.ts:143-145`), i.e.
/// `"Voice Over Take {n}.{ext}"`. `ext` is trimmed and leading dots
/// are stripped; a blank extension falls back to
/// [`DEFAULT_TAKE_EXTENSION`] (`"wav"`, the native default -- the web
/// side always carries a real extension). The number is formatted
/// as given (callers pass [`next_take_number`]'s result, never 0).
pub fn take_file_name(number: usize, ext: &str) -> String {
    let ext = ext.trim().trim_start_matches('.');
    let ext = if ext.is_empty() {
        DEFAULT_TAKE_EXTENSION
    } else {
        ext
    };
    format!("{}.{}", take_name(number), ext)
}

/// Choose the existing track index a new take should land on.
///
/// Simplified native core of web `chooseTakeTrack`
/// (`voiceover-logic.ts:208-222`), which returns the preferred track
/// when usable and otherwise a *new* `"Voice Over"` track. Here tracks
/// are owned elsewhere, so `None` means **the caller creates a new
/// track** (named [`VOICE_OVER_TRACK_NAME`] /
/// `"Voice Over 2"`/... per web `nextVoiceTrackName`,
/// `voiceover-logic.ts:194-202`) and uses its index. The web failure
/// reasons (`requested` for no target, `unavailable` for a
/// missing/non-audio/locked target, `occupied` for a clash,
/// `voiceover-logic.ts:215-220`) all collapse to this fallthrough.
///
/// `track_is_audio[i]` must be `true` only for tracks a take may be
/// recorded onto (audio per the caller's model; fold locked/occupied
/// ineligibility into `false` -- occupancy/locking are not encoded
/// in this slice). Precedence:
///
/// 1. `preferred`, when in range and audio;
/// 2. `existing_voiceover_track` (an existing Voice Over track), when
///    in range and audio;
/// 3. the **last** audio track;
/// 4. `None` (caller creates a new Voice Over track).
pub fn choose_take_track(
    track_is_audio: &[bool],
    preferred: Option<usize>,
    existing_voiceover_track: Option<usize>,
) -> Option<usize> {
    let usable = |index: Option<usize>| {
        index.filter(|&i| track_is_audio.get(i).is_some_and(|&is_audio| is_audio))
    };
    if let Some(index) = usable(preferred) {
        return Some(index);
    }
    if let Some(index) = usable(existing_voiceover_track) {
        return Some(index);
    }
    track_is_audio.iter().rposition(|&is_audio| is_audio)
}

/// Takes listed by path: clones de-duplicated by exact `path` (the
/// **first** occurrence in input order wins, keeping its
/// duration/device), then sorted ascending by `path` (plain string
/// order over the full stored path). The input slice is untouched.
///
/// Native analog of web `listVoiceOverTakes`
/// (`voiceover-logic.ts:236-262`), adapted: web filters to voice-over
/// media names, strips extensions, and orders legacy recordings (by
/// start time) before numbered takes (ascending number); a
/// [`RecordedTake`] is already a finished take, so nothing is
/// filtered or renamed here, and it carries no start time to order
/// by -- path order is the deterministic listing instead.
pub fn sorted_takes(takes: &[RecordedTake]) -> Vec<RecordedTake> {
    use std::collections::HashSet;

    let mut seen: HashSet<&str> = HashSet::new();
    let mut deduped: Vec<RecordedTake> = takes
        .iter()
        .filter(|take| seen.insert(take.path.as_str()))
        .cloned()
        .collect();
    deduped.sort_by(|a, b| a.path.cmp(&b.path));
    deduped
}

/// Sanitized duration of one take for the aggregate helpers below:
/// the stored `duration_sec` through [`sanitize_seconds`] (finite
/// and `> 0.0` kept verbatim; zero/negative/non-finite become
/// `0.0`). A sanitized `0.0` marks an invalid/empty take -- no audio
/// was captured -- and yields `None` here so the aggregates skip it.
/// This also covers takes that arrive already collapsed to `0.0` by
/// [`RecordedTake::new`] / `add_take` sanitizing.
fn sanitized_take_duration_sec(take: &RecordedTake) -> Option<f64> {
    let duration_sec = sanitize_seconds(take.duration_sec);
    if duration_sec > 0.0 {
        Some(duration_sec)
    } else {
        None
    }
}

/// Total length of `takes` in seconds (T2062): the sum of the
/// sanitized take durations (see [`sanitized_take_duration_sec`]),
/// added in input order. Invalid durations -- non-finite, negative,
/// or zero, i.e. everything that sanitizes to `0.0` -- are skipped
/// (they contribute nothing) instead of failing the sum or poisoning
/// it with NaN/infinity. An empty slice, or one where every take is
/// invalid, sums to `0.0`.
pub fn takes_total_duration_sec(takes: &[RecordedTake]) -> f64 {
    takes
        .iter()
        .filter_map(sanitized_take_duration_sec)
        .sum()
}

/// Index of the longest take in `takes` (T2062): the take with the
/// maximum sanitized duration (see [`sanitized_take_duration_sec`]).
/// Ties go to the **first** such take (smallest index; a later take
/// must be strictly longer to replace it). Returns `None` when
/// `takes` is empty or every take is invalid/empty (its duration
/// sanitizes to `0.0`) -- there is no usable take to pick.
pub fn longest_take_index(takes: &[RecordedTake]) -> Option<usize> {
    let mut longest: Option<(usize, f64)> = None;
    for (index, take) in takes.iter().enumerate() {
        if let Some(duration_sec) = sanitized_take_duration_sec(take) {
            let is_longer =
                longest.is_none_or(|(_, best_sec)| duration_sec > best_sec);
            if is_longer {
                longest = Some((index, duration_sec));
            }
        }
    }
    longest.map(|(index, _)| index)
}

/// `mm:ss.s` label for one take's duration (T2111), e.g. a
/// `duration_sec` of `65.5` -> `"01:05.5"`. Pure delegate to
/// [`recording_elapsed_label`] (T1928) on the take's **raw**
/// `duration_sec` -- deliberately not the private
/// [`sanitized_take_duration_sec`] (T2062) the aggregate helpers
/// above use to skip invalid takes: this is a per-take display
/// label, so an invalid duration is labeled, not skipped. The
/// delegate sanitizes negative/non-finite input to `0`, so such a
/// take yields `"00:00.0"` with no extra guard here.
pub fn take_duration_label(take: &RecordedTake) -> String {
    recording_elapsed_label(take.duration_sec)
}

/// [`take_duration_label`] for each take in `takes` (T2111): one
/// `mm:ss.s` label per input take, in input order.
/// Length-preserving and positional -- unlike
/// [`takes_total_duration_sec`], invalid takes are not skipped: a
/// zero/negative/non-finite duration labels as `"00:00.0"` (via
/// the delegate's sanitization). An empty slice yields an empty
/// vec. The input slice is untouched.
pub fn takes_duration_labels(takes: &[RecordedTake]) -> Vec<String> {
    takes.iter().map(take_duration_label).collect()
}

/// Display label for one take's input device (T2130): the take's
/// `device` trimmed when non-blank, else [`DEFAULT_DEVICE_NAME`]
/// (`None` and blank/whitespace-only devices both mean the system
/// default microphone; see [`RecordedTake::device`]). Only the ends
/// are trimmed -- interior whitespace is preserved verbatim. Pure:
/// the take is untouched.
pub fn take_device_label(take: &RecordedTake) -> String {
    match take.device.as_deref() {
        Some(device) => {
            let trimmed = device.trim();
            if trimmed.is_empty() {
                DEFAULT_DEVICE_NAME.to_string()
            } else {
                trimmed.to_string()
            }
        }
        None => DEFAULT_DEVICE_NAME.to_string(),
    }
}

/// Indices into `takes` sorted by sanitized duration (T2083): the
/// shared core of [`takes_sorted_by_duration_desc`] /
/// [`takes_sorted_by_duration_asc`], which the `descending` flag
/// selects between. Durations come from
/// [`sanitized_take_duration_sec`] (finite `> 0.0` kept verbatim,
/// everything else `None`), with `None` mapped to `0.0` -- so an
/// invalid/empty take (zero, negative, NaN, +/-infinity, or already
/// collapsed to `0.0` by [`RecordedTake::new`]) sorts as duration
/// `0.0`: first ascending, last descending. Ordering is **stable**
/// (`slice::sort_by`): takes with equal (sanitized) durations keep
/// their original slice order in *both* directions, so ascending is
/// deliberately not the reverse of descending (a reversed list would
/// flip every tie group, invalid takes included). Returns one index
/// per input take (no de-duplication, unlike [`sorted_takes`]); an
/// empty slice yields an empty vec. The input slice is untouched.
fn takes_sorted_by_duration(takes: &[RecordedTake], descending: bool) -> Vec<usize> {
    use std::cmp::Ordering;

    let durations: Vec<f64> = takes
        .iter()
        .map(|take| sanitized_take_duration_sec(take).unwrap_or(0.0))
        .collect();
    let mut indices: Vec<usize> = (0..takes.len()).collect();
    indices.sort_by(|&a, &b| {
        // Sanitized durations are always finite and `>= 0.0`, so the
        // comparison never actually fails; `Equal` only keeps the
        // stable tie order if it somehow did.
        let ordering = durations[a]
            .partial_cmp(&durations[b])
            .unwrap_or(Ordering::Equal);
        if descending {
            ordering.reverse()
        } else {
            ordering
        }
    });
    indices
}

/// Indices into `takes` sorted by sanitized duration descending
/// (T2083): longest first. See the shared core
/// `takes_sorted_by_duration` for the sanitizing, invalid-as-`0.0`
/// (invalid takes sort last), and stable-tie (original slice order)
/// rules.
pub fn takes_sorted_by_duration_desc(takes: &[RecordedTake]) -> Vec<usize> {
    takes_sorted_by_duration(takes, true)
}

/// Indices into `takes` sorted by sanitized duration ascending
/// (T2083): shortest first. See the shared core
/// `takes_sorted_by_duration` for the sanitizing, invalid-as-`0.0`
/// (invalid takes sort first), and stable-tie (original slice order)
/// rules. Not the reverse of [`takes_sorted_by_duration_desc`]:
/// tie groups (including the invalid group) keep slice order here
/// too.
pub fn takes_sorted_by_duration_asc(takes: &[RecordedTake]) -> Vec<usize> {
    takes_sorted_by_duration(takes, false)
}

/// On-disk size of the take file at `path` (T2067), in bytes: the
/// `len()` of [`std::fs::metadata`] for `path`. Any metadata error --
/// a missing file, a permission failure, a dangling path, ... --
/// yields `None` instead of propagating: a size is display-only
/// metadata, never a reason to fail take listing/placement, so the
/// caller-facing [`take_file_size_label`] degrades to `"unknown size"`.
pub fn take_file_size_bytes(path: &Path) -> Option<u64> {
    std::fs::metadata(path).ok().map(|metadata| metadata.len())
}

/// Human-readable label for the take file at `path` (T2067): the
/// result of [`take_file_size_bytes`] formatted by
/// [`format_take_size_bytes`], or exactly `"unknown size"` when the
/// size is unavailable (`take_file_size_bytes` returned `None`, e.g.
/// the take file was deleted or never written).
pub fn take_file_size_label(path: &Path) -> String {
    match take_file_size_bytes(path) {
        Some(bytes) => format_take_size_bytes(bytes),
        None => "unknown size".to_string(),
    }
}

/// Human-readable byte size (T2067) -- the pure core of
/// [`take_file_size_label`]'s formatting: exact bytes below 1 KiB
/// (`"512 B"`), otherwise one decimal in the largest 1024-based
/// binary unit that keeps the value >= 1 (`"1.5 KiB"`, `"20.0 GiB"`),
/// capping at PiB for absurd totals. Defined locally in this module
/// only (no `format_bytes` helper existed in this file to reuse);
/// its rules are documented here.
pub fn format_take_size_bytes(bytes: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64;
    let mut unit = 0usize;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

/// Total on-disk size of `takes` (T2162), in bytes: the sum of
/// [`take_file_size_bytes`] over every take, reading each take's
/// `path` (`String`) via [`Path::new`].
///
/// Semantics (chosen for T2162 and pinned by the tests below):
///
/// - An empty slice yields `None` -- there are no takes to total,
///   which stays distinct from a genuine zero-byte total.
/// - Any non-empty slice yields `Some(sum)`, where present files
///   contribute their metadata `len()` and missing/unreadable files
///   contribute `0`. In particular an all-missing non-empty slice is
///   `Some(0)`, **not** `None`: `None` is reserved for "no takes at
///   all". Pair this with [`takes_missing_file_count`] to tell that
///   case apart from present zero-byte files (all-missing: missing
///   count > 0; zero-byte present: missing count 0; both total 0).
/// - Summation is saturating (`u64::MAX` cap), so absurd totals
///   never wrap or panic.
/// - Each take entry counts once: a duplicated `path` contributes
///   its size (or its missing count, in
///   [`takes_missing_file_count`]) once per occurrence.
///
/// Pure with respect to the input slice (untouched); the only
/// effect is `metadata` reads on the take files.
pub fn takes_total_size_bytes(takes: &[RecordedTake]) -> Option<u64> {
    if takes.is_empty() {
        return None;
    }
    Some(
        takes
            .iter()
            .fold(0u64, |total, take| {
                total.saturating_add(
                    take_file_size_bytes(Path::new(&take.path)).unwrap_or(0),
                )
            }),
    )
}

/// Number of `takes` whose file cannot be sized (T2162): takes for
/// which `std::fs::metadata` on the take's `path` errors -- a missing
/// or dangling file, a permission failure, ... -- i.e. exactly the
/// takes where [`take_file_size_bytes`] returns `None`. Duplicated
/// paths count once per occurrence; an empty slice yields `0`.
///
/// This is the complement [`takes_total_size_bytes`] needs: missing
/// takes contribute `0` to that total, so a non-zero count here
/// means the total covers only the present files (an all-missing
/// non-empty slice totals `Some(0)` with count == `takes.len()`).
pub fn takes_missing_file_count(takes: &[RecordedTake]) -> usize {
    takes
        .iter()
        .filter(|take| take_file_size_bytes(Path::new(&take.path)).is_none())
        .count()
}

/// One enumerated audio input device, as reported by
/// [`CaptureBackend::enumerate_devices`]. `name` is the device name
/// the backend expects in `start_monitor` / `start_recording`
/// (matching the panel's `device_name` text); `is_default` marks the
/// system-default input, if the backend knows which one it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureDevice {
    /// Device name (e.g. `"USB Mic"`); passed verbatim to the backend
    /// when this device is selected.
    pub name: String,
    /// Whether this is the system-default input device.
    pub is_default: bool,
}

impl CaptureDevice {
    /// Build a device entry; `name` is trimmed (surrounding
    /// whitespace from a backend enumeration is never significant).
    pub fn new(name: impl Into<String>, is_default: bool) -> Self {
        Self {
            name: name.into().trim().to_string(),
            is_default,
        }
    }
}

/// Pick which enumerated input device a start should open (T2025):
/// the input-side mirror of `audio_preview::resolve_output_device_name`
/// (T1711) over a [`CaptureBackend::enumerate_devices`] list
/// (`Vec<CaptureDevice>`, e.g. as stored by
/// [`VoiceoverPanelState::refresh_devices`]).
///
/// - `None`, or `Some` blank/whitespace-only: the device marked
///   `is_default` (first such entry with a usable name), else the
///   first entry with a usable name -- i.e. the system default when
///   the backend marked one. Surrounding whitespace on device names
///   is never significant (names are compared and returned trimmed).
/// - `Some(name)`: an exact, case-sensitive match of the trimmed
///   request against a trimmed device name; the canonical (trimmed)
///   device name is returned. No match yields `None`.
///
/// `None` overall when `devices` has no usable (non-blank) name.
///
/// Unlike [`resolve_device_name`] (the cpal start path's
/// vanished-device retry over bare names plus a separate default),
/// this helper never silently substitutes: an unknown requested name
/// yields `None` even when a default-marked device exists, so the
/// caller explicitly falls back (e.g. re-calling with `None`) instead
/// of recording from a different microphone unnoticed. The default is
/// likewise derived only from the `is_default` marking inside
/// `devices`, never from a name outside the list, and
/// [`DEFAULT_DEVICE_NAME`] gets no placeholder special case here (it
/// is an ordinary name: it matches only a device literally so named).
pub fn pick_input_device(
    devices: &[CaptureDevice],
    requested: Option<&str>,
) -> Option<String> {
    if let Some(wanted) = requested.and_then(trimmed_nonempty) {
        return devices.iter().find_map(|device| {
            let trimmed = trimmed_nonempty(&device.name)?;
            if trimmed == wanted {
                Some(trimmed)
            } else {
                None
            }
        });
    }
    devices
        .iter()
        .filter(|device| device.is_default)
        .find_map(|device| trimmed_nonempty(&device.name))
        .or_else(|| {
            devices
                .iter()
                .find_map(|device| trimmed_nonempty(&device.name))
        })
}

/// One device-picker entry from [`device_options`]: a display
/// label paired with the stored device name (`None` for the
/// system-default entry).
pub type DeviceOption = (String, Option<String>);

/// Options for the voiceover panel's device picker (T2362): the
/// `System default` entry (`None`) plus one entry per usable
/// enumerated input device, mirroring the settings Audio-tab
/// output-device picker (T2303 in `settings.rs`). Pure: `current`
/// is the panel's current selection (`None`/blank/the
/// [`DEFAULT_DEVICE_NAME`] placeholder all mean the system default,
/// via `sanitized_device_name`) and `enumerated` is the backend
/// list as stored by [`VoiceoverPanelState::refresh_devices`]
/// (kept in backend order).
///
/// - The first entry is always `("System default", None)` -- the
///   option the previous name-only picker lacked, so returning to
///   the system default is an explicit pick instead of picking the
///   default-marked device by name.
/// - Each enumerated device with a usable (non-blank, trimmed)
///   name follows as `(name, Some(name))`; the entry marked
///   `is_default` is labelled `"{name} (default)"` (the panel's
///   existing wording). Blank names are skipped, as the cpal
///   enumeration already skips them.
/// - A remembered `current` device that enumeration does not
///   currently offer (unplugged) is inserted right after System
///   default as `(name, Some(name))`, so the draft still matches an
///   entry and the selection is kept verbatim until the user picks
///   another (the T2303 settings-picker rule). A `current` that is
///   enumerated adds no duplicate entry.
pub fn device_options(
    current: Option<&str>,
    enumerated: &[CaptureDevice],
) -> Vec<DeviceOption> {
    let current = sanitized_device_name(current);
    let mut options = vec![("System default".to_string(), None)];
    if let Some(name) = &current {
        let enumerated_names: Vec<String> = enumerated
            .iter()
            .filter_map(|device| trimmed_nonempty(&device.name))
            .collect();
        if !enumerated_names.contains(name) {
            options.push((name.clone(), Some(name.clone())));
        }
    }
    for device in enumerated {
        if let Some(name) = trimmed_nonempty(&device.name) {
            let label = if device.is_default {
                format!("{name} (default)")
            } else {
                name.clone()
            };
            options.push((label, Some(name)));
        }
    }
    options
}

/// Backend-agnostic capture seam (shapes per the capture audit §4 so
/// either a cpal backend or an ffmpeg `-f dshow` backend can implement
/// it). The app owns the (boxed) backend and drives it against the
/// panel state machine; the panel itself only stores
/// `backend_wired: bool`. Every method is object-safe, so
/// `Box<dyn CaptureBackend>` works.
pub trait CaptureBackend {
    /// Open the input for level monitoring ("Check level") without
    /// recording. `device: None` = system default.
    fn start_monitor(&mut self, device: Option<&str>) -> Result<(), VoiceoverError>;
    /// Start capturing a take. `device: None` = system default.
    fn start_recording(&mut self, device: Option<&str>) -> Result<(), VoiceoverError>;
    /// Stop capturing and return the finished take (file already
    /// written). Err on device/IO failure or if nothing was started.
    fn stop(&mut self) -> Result<RecordedTake, VoiceoverError>;
    /// Discard any in-progress capture and release the device.
    /// Must not panic and is a no-op when idle.
    fn cancel(&mut self);
    /// Enumerate the available input devices, in the backend's own
    /// order (the panel preserves it verbatim; see
    /// [`VoiceoverPanelState::refresh_devices`]).
    ///
    /// The default implementation returns
    /// [`VoiceoverError::CaptureNotWired`], so backends written before
    /// enumeration existed keep compiling unchanged.
    ///
    /// An empty list is `Ok(vec![])`, **not** an error: it simply
    /// means no devices were enumerated (the panel then keeps its
    /// free-text device field). Failures are typed
    /// [`VoiceoverError`]s instead -- `CaptureNotWired` when
    /// enumeration is unsupported, `NoDevice` /
    /// `DeviceUnavailable(..)` / `Io(..)` for platform failures.
    /// No new error variant was needed for enumeration.
    fn enumerate_devices(&self) -> Result<Vec<CaptureDevice>, VoiceoverError> {
        Err(VoiceoverError::CaptureNotWired)
    }
}

/// Placeholder backend used until a real one lands: every
/// start/stop/enumeration fails honestly with
/// [`VoiceoverError::CaptureNotWired`]; `cancel` is a no-op. Never
/// pretends a take happened.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NotWiredBackend;

impl CaptureBackend for NotWiredBackend {
    fn start_monitor(&mut self, _device: Option<&str>) -> Result<(), VoiceoverError> {
        Err(VoiceoverError::CaptureNotWired)
    }

    fn start_recording(&mut self, _device: Option<&str>) -> Result<(), VoiceoverError> {
        Err(VoiceoverError::CaptureNotWired)
    }

    fn stop(&mut self) -> Result<RecordedTake, VoiceoverError> {
        Err(VoiceoverError::CaptureNotWired)
    }

    fn cancel(&mut self) {}

    // Explicit override (rather than relying on the trait default,
    // which returns the same error) so the not-wired message stays
    // obvious at this call site.
    fn enumerate_devices(&self) -> Result<Vec<CaptureDevice>, VoiceoverError> {
        Err(VoiceoverError::CaptureNotWired)
    }
}

// ---------------------------------------------------------------------------
// Real capture backend: cpal input stream + hound WAV writer (T1046,
// Phase 0+1 of ci-logs/VOICEOVER-BACKEND-RESEARCH.md)
// ---------------------------------------------------------------------------
//
// Trait contract followed exactly (the trait above is unchanged):
//
//   fn start_monitor(&mut self, device: Option<&str>) -> Result<(), VoiceoverError>;
//   fn start_recording(&mut self, device: Option<&str>) -> Result<(), VoiceoverError>;
//   fn stop(&mut self) -> Result<RecordedTake, VoiceoverError>;
//   fn cancel(&mut self);
//   fn enumerate_devices(&self) -> Result<Vec<CaptureDevice>, VoiceoverError>
//
// The trait carries neither an output path nor a level channel, so the
// backend closes both gaps without touching the trait:
// - Output path: conveyed before a take via the inherent
//   [`CpalCaptureBackend::set_output_path`] /
//   [`CpalCaptureBackend::set_output_directory`] setters; when neither
//   is set the backend allocates
//   `take_file_name(next_take_number(..), "wav")` under
//   `<temp_dir>/openreel-voiceover`. [`CaptureBackend::stop`] returns
//   that path in the [`RecordedTake`].
// - Level: samples feed a shared RMS store; the integrator's meter
//   sampler closure reads [`CpalCaptureBackend::monitor_level`]
//   (smoothing lives backend-side, per the research doc).
//
// Threading (verified against cpal 0.15.3 docs.rs): `cpal::Stream`
// (the platform-dispatch wrapper) is `!Send + !Sync`, so it cannot be
// stored in this struct -- not even inside a `Mutex`, which is `Send`
// only when its contents are. A dedicated capture thread therefore
// owns the stream for its lifetime (the research doc's section-10
// fallback, adopted up front): this struct only ever holds an
// `mpsc` command sender + the thread handle, the writer-thread
// handle, and `Arc<Mutex<..>>` shared stores, so the backend itself
// stays `Send`. The realtime callback does three things only:
// convert samples (level RMS + i16 PCM), forward blocks over a
// channel when recording, and record stream errors into a slot.
// WAV writing happens on a writer thread owning the
// `hound::WavWriter`; `stop()` joins it before returning the take.

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::sync::{mpsc, Arc, Mutex, MutexGuard};

/// Lock a mutex, recovering the inner value if a previous holder
/// panicked (poison must never panic the capture/cancel paths).
fn lock_mutex<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Trimmed, non-empty device name from a backend enumeration;
/// `None` for blank names. (Actual device names: unlike a *requested*
/// name, a real device literally called "Default microphone" is not
/// placeholder-filtered here.)
fn trimmed_nonempty(name: &str) -> Option<String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Sanitize a *requested* device selection: trimmed; blank and the
/// panel's [`DEFAULT_DEVICE_NAME`] placeholder both mean "system
/// default" (`None`).
fn sanitized_device_name(device: Option<&str>) -> Option<String> {
    let trimmed = device?.trim();
    if trimmed.is_empty() || trimmed == DEFAULT_DEVICE_NAME {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Pure device resolution: which device name a start should open.
///
/// - A non-blank requested name (after trimming; the
///   [`DEFAULT_DEVICE_NAME`] placeholder counts as "no request")
///   wins when it exactly matches a trimmed entry in `available`.
/// - Otherwise the system default (trimmed) wins -- the
///   vanished-device fallback: a remembered mic that is gone retries
///   with the system default once instead of failing.
/// - Otherwise the first usable (non-blank) entry in `available`.
/// - `None` only when nothing usable exists; the caller then falls
///   back to `default_input_device()` directly or reports
///   [`VoiceoverError::NoDevice`].
pub fn resolve_device_name(
    requested: Option<&str>,
    available: &[String],
    default: Option<&str>,
) -> Option<String> {
    if let Some(wanted) = sanitized_device_name(requested) {
        if let Some(found) = available
            .iter()
            .find_map(|name| match trimmed_nonempty(name) {
                Some(trimmed) if trimmed == wanted => Some(trimmed),
                _ => None,
            })
        {
            return Some(found);
        }
        // Requested device vanished: fall through to the default.
    }
    if let Some(default_name) = sanitized_device_name(default) {
        return Some(default_name);
    }
    available.iter().find_map(|name| trimmed_nonempty(name))
}

/// Clamp a float sample to `[-1.0, 1.0]`; NaN becomes silence (`0.0`),
/// infinities saturate (the module's sanitize-to-0 convention applies
/// to levels, but a full-scale float sample is a loud sample, not a
/// missing one).
pub(crate) fn normalize_f32_sample(sample: f32) -> f32 {
    if sample.is_nan() {
        0.0
    } else {
        sample.clamp(-1.0, 1.0)
    }
}

/// Convert one normalized float sample to PCM16 (`round(x * 32767)`,
/// so both extremes are symmetric: `1.0 -> 32767`, `-1.0 -> -32767`).
pub(crate) fn f32_to_i16_pcm(sample: f32) -> i16 {
    let scaled = (normalize_f32_sample(sample) * 32767.0).round();
    scaled.clamp(-32767.0, 32767.0) as i16
}

/// Per-format sample conversions the cpal callback needs: normalized
/// float for the meter, exact PCM16 for the WAV. Integer formats
/// convert losslessly (identity/shift), floats go through
/// [`f32_to_i16_pcm`].
trait CaptureSampleConvert: Copy {
    fn to_normalized_f32(self) -> f32;
    fn to_i16_pcm(self) -> i16;
}

impl CaptureSampleConvert for f32 {
    fn to_normalized_f32(self) -> f32 {
        normalize_f32_sample(self)
    }
    fn to_i16_pcm(self) -> i16 {
        f32_to_i16_pcm(self)
    }
}

impl CaptureSampleConvert for f64 {
    fn to_normalized_f32(self) -> f32 {
        normalize_f32_sample(self as f32)
    }
    fn to_i16_pcm(self) -> i16 {
        f32_to_i16_pcm(self as f32)
    }
}

impl CaptureSampleConvert for i8 {
    fn to_normalized_f32(self) -> f32 {
        self as f32 / 128.0
    }
    fn to_i16_pcm(self) -> i16 {
        ((self as i32) << 8) as i16
    }
}

impl CaptureSampleConvert for i16 {
    fn to_normalized_f32(self) -> f32 {
        self as f32 / 32768.0
    }
    fn to_i16_pcm(self) -> i16 {
        self
    }
}

impl CaptureSampleConvert for i32 {
    fn to_normalized_f32(self) -> f32 {
        self as f32 / 2147483648.0
    }
    fn to_i16_pcm(self) -> i16 {
        (self >> 16) as i16
    }
}

impl CaptureSampleConvert for i64 {
    fn to_normalized_f32(self) -> f32 {
        (self as f64 / 9223372036854775808.0) as f32
    }
    fn to_i16_pcm(self) -> i16 {
        (self >> 48) as i16
    }
}

impl CaptureSampleConvert for u8 {
    fn to_normalized_f32(self) -> f32 {
        (self as f32 - 128.0) / 128.0
    }
    fn to_i16_pcm(self) -> i16 {
        (((self as i32) - 128) << 8) as i16
    }
}

impl CaptureSampleConvert for u16 {
    fn to_normalized_f32(self) -> f32 {
        (self as f32 - 32768.0) / 32768.0
    }
    fn to_i16_pcm(self) -> i16 {
        (self as i32 - 32768) as i16
    }
}

impl CaptureSampleConvert for u32 {
    fn to_normalized_f32(self) -> f32 {
        ((self as f64 - 2147483648.0) / 2147483648.0) as f32
    }
    fn to_i16_pcm(self) -> i16 {
        (((self as i64) - 2147483648) >> 16) as i16
    }
}

impl CaptureSampleConvert for u64 {
    fn to_normalized_f32(self) -> f32 {
        ((self as f64 - 9223372036854775808.0) / 9223372036854775808.0) as f32
    }
    fn to_i16_pcm(self) -> i16 {
        ((self >> 48) as i64 - 32768) as i16
    }
}

/// RMS level (`0.0..=1.0`) of normalized float samples; non-finite
/// samples count as silence, empty input is `0.0`. Reference
/// implementation of the accumulation the realtime callback performs
/// inline (it mirrors this formula without building a float buffer).
pub(crate) fn rms_level_f32(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let mut sum_sq = 0.0f64;
    for &sample in samples {
        let normalized = normalize_f32_sample(sample) as f64;
        sum_sq += normalized * normalized;
    }
    sanitize_mic_level((sum_sq / samples.len() as f64).sqrt() as f32)
}

/// Backend-side meter smoothing (web parity): instant attack, release
/// decays by 0.85 per callback block -- `max(instant, previous *
/// 0.85)`, both sanitized to `0.0..=1.0`.
pub(crate) fn smoothed_meter_level(previous: f32, instant: f32) -> f32 {
    let previous = sanitize_mic_level(previous);
    let instant = sanitize_mic_level(instant);
    sanitize_mic_level(instant.max(previous * 0.85))
}

/// PCM16 WAV spec for a take at the device's native rate/channel
/// count (no resampling/downmix in v1: the header tells the truth
/// about what the device delivered).
fn wav_spec_pcm16(sample_rate: u32, channels: u16) -> hound::WavSpec {
    hound::WavSpec {
        channels,
        sample_rate,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    }
}

/// Shared smoothed-RMS level slot between the capture callback
/// and [`CpalCaptureBackend::monitor_level`] readers.
type CaptureLevelSlot = Arc<Mutex<f32>>;

/// Shared callback-side WAV writer sender slot; `Some` exactly
/// while recording (see [`spawn_wav_writer`]).
type WavWriterSlot = Arc<Mutex<Option<mpsc::Sender<Vec<i16>>>>>;

/// Shared first-stream-error slot written by the capture
/// callback and polled by [`CpalCaptureBackend::stream_error`].
type StreamErrorSlot = Arc<Mutex<Option<String>>>;

/// Handle of the WAV writer thread spawned by
/// [`spawn_wav_writer`]: joining it yields the interleaved
/// sample count written, or the writer's `Err(String)` failure.
type WavWriterHandle = std::thread::JoinHandle<Result<u64, String>>;

/// Sender/handle pair from [`spawn_wav_writer`]: PCM16 blocks go
/// in through the sender and the written sample count comes
/// back through the handle.
type WavWriterSpawn = (mpsc::Sender<Vec<i16>>, WavWriterHandle);

/// Spawn the WAV writer thread: it owns the `hound::WavWriter`,
/// drains interleaved PCM16 blocks from the channel until every
/// sender is dropped, finalizes the header, and returns the number
/// of samples written (interleaved, i.e. frames x channels). Errors
/// travel back as `Err(String)` for the [VoiceoverError::Io] mapping
/// at `stop()` time.
fn spawn_wav_writer(
    path: PathBuf,
    spec: hound::WavSpec,
) -> WavWriterSpawn {
    let (sender, receiver) = mpsc::channel::<Vec<i16>>();
    let handle = std::thread::spawn(move || {
        let mut writer =
            hound::WavWriter::create(&path, spec).map_err(|error| error.to_string())?;
        let mut written: u64 = 0;
        while let Ok(block) = receiver.recv() {
            for sample in block {
                writer
                    .write_sample(sample)
                    .map_err(|error| error.to_string())?;
                written = written.saturating_add(1);
            }
        }
        writer.finalize().map_err(|error| error.to_string())?;
        Ok(written)
    });
    (sender, handle)
}

/// Allocate the next take file under `directory` (created if needed):
/// `take_file_name(next_take_number(existing), "wav")`, reusing the
/// module's numbering helpers so allocations never collide with
/// takes already on disk there.
fn allocate_take_path(directory: &Path) -> Result<PathBuf, VoiceoverError> {
    std::fs::create_dir_all(directory)?;
    let mut existing: Vec<RecordedTake> = Vec::new();
    if let Ok(entries) = std::fs::read_dir(directory) {
        for entry in entries.flatten() {
            existing.push(RecordedTake::new(
                entry.path().display().to_string(),
                0.0,
                None,
            ));
        }
    }
    Ok(directory.join(take_file_name(
        next_take_number(&existing),
        DEFAULT_TAKE_EXTENSION,
    )))
}

/// What a successfully started capture stream reports back to the
/// backend (device attribution + WAV writer spec + duration math).
#[derive(Debug, Clone, PartialEq, Eq)]
struct CaptureStartedInfo {
    device_name: Option<String>,
    sample_rate: u32,
    channels: u16,
}

/// Commands for the capture thread (the only thread allowed to touch
/// the `!Send` cpal stream). Replies travel back on per-call
/// one-shot channels.
enum CaptureCommand {
    Start {
        requested_device: Option<String>,
        reply: mpsc::Sender<Result<CaptureStartedInfo, VoiceoverError>>,
    },
    /// Drop the stream (if any) and acknowledge once the drop -- and
    /// therefore the callback's closure -- is gone. Sent before the
    /// WAV writer is joined so no sender can remain alive.
    StopStream {
        reply: mpsc::Sender<()>,
    },
    /// Drop the stream, acknowledge, and exit the thread.
    Shutdown {
        reply: mpsc::Sender<()>,
    },
}

/// Build one typed input stream. The data callback converts the
/// block to normalized-float RMS (always) and to interleaved PCM16
/// (only while the writer slot holds a sender, i.e. while recording)
/// and forwards it with a non-blocking channel send; the error
/// callback keeps the first stream error in the shared slot for the
/// app to poll.
#[allow(clippy::too_many_arguments)]
fn build_typed_input_stream<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    level: CaptureLevelSlot,
    writer_slot: WavWriterSlot,
    stream_error_slot: StreamErrorSlot,
) -> Result<cpal::Stream, VoiceoverError>
where
    T: CaptureSampleConvert + cpal::SizedSample,
{
    let stream = device
        .build_input_stream(
            config,
            move |data: &[T], _info: &cpal::InputCallbackInfo| {
                let writer_tx = lock_mutex(&writer_slot).clone();
                let mut block: Option<Vec<i16>> =
                    writer_tx.as_ref().map(|_| Vec::with_capacity(data.len()));
                let mut sum_sq = 0.0f64;
                for &sample in data {
                    // Trait impls already sanitize/clamp, so this
                    // accumulation mirrors `rms_level_f32` exactly.
                    let normalized = sample.to_normalized_f32() as f64;
                    sum_sq += normalized * normalized;
                    if let Some(block) = block.as_mut() {
                        block.push(sample.to_i16_pcm());
                    }
                }
                let instant = if data.is_empty() {
                    0.0
                } else {
                    (sum_sq / data.len() as f64).sqrt() as f32
                };
                {
                    let mut stored = lock_mutex(&level);
                    *stored = smoothed_meter_level(*stored, instant);
                }
                if let (Some(tx), Some(block)) = (writer_tx, block) {
                    let _ = tx.send(block);
                }
            },
            move |error: cpal::StreamError| {
                let mut slot = lock_mutex(&stream_error_slot);
                if slot.is_none() {
                    *slot = Some(error.to_string());
                }
            },
            None,
        )
        .map_err(|error| VoiceoverError::DeviceUnavailable(error.to_string()))?;
    Ok(stream)
}

/// Dispatch on the device's sample format (0.15.3's enum is
/// `#[non_exhaustive]`, hence the wildcard arm: unknown/future
/// formats are an honest `Io` failure, never a panic).
fn build_stream_for_format(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    sample_format: cpal::SampleFormat,
    level: CaptureLevelSlot,
    writer_slot: WavWriterSlot,
    stream_error_slot: StreamErrorSlot,
) -> Result<cpal::Stream, VoiceoverError> {
    match sample_format {
        cpal::SampleFormat::F32 => {
            build_typed_input_stream::<f32>(device, config, level, writer_slot, stream_error_slot)
        }
        cpal::SampleFormat::F64 => {
            build_typed_input_stream::<f64>(device, config, level, writer_slot, stream_error_slot)
        }
        cpal::SampleFormat::I8 => {
            build_typed_input_stream::<i8>(device, config, level, writer_slot, stream_error_slot)
        }
        cpal::SampleFormat::I16 => {
            build_typed_input_stream::<i16>(device, config, level, writer_slot, stream_error_slot)
        }
        cpal::SampleFormat::I32 => {
            build_typed_input_stream::<i32>(device, config, level, writer_slot, stream_error_slot)
        }
        cpal::SampleFormat::I64 => {
            build_typed_input_stream::<i64>(device, config, level, writer_slot, stream_error_slot)
        }
        cpal::SampleFormat::U8 => {
            build_typed_input_stream::<u8>(device, config, level, writer_slot, stream_error_slot)
        }
        cpal::SampleFormat::U16 => {
            build_typed_input_stream::<u16>(device, config, level, writer_slot, stream_error_slot)
        }
        cpal::SampleFormat::U32 => {
            build_typed_input_stream::<u32>(device, config, level, writer_slot, stream_error_slot)
        }
        cpal::SampleFormat::U64 => {
            build_typed_input_stream::<u64>(device, config, level, writer_slot, stream_error_slot)
        }
        other => Err(VoiceoverError::Io(format!(
            "unsupported audio sample format {other:?}"
        ))),
    }
}

/// Started stream plus its capture info, as built by
/// [`build_and_play_input_stream`] on the capture thread.
type CaptureStreamStart = (cpal::Stream, CaptureStartedInfo);

/// Select the input device + its default config, build the stream
/// and play it. Runs on the capture thread (the returned stream is
/// `!Send` and must never leave it).
fn build_and_play_input_stream(
    requested_device: Option<&str>,
    level: &CaptureLevelSlot,
    writer_slot: &WavWriterSlot,
    stream_error_slot: &StreamErrorSlot,
) -> Result<CaptureStreamStart, VoiceoverError> {
    if cpal::available_hosts().is_empty() {
        return Err(VoiceoverError::DeviceUnavailable(
            "no audio host is available on this platform".to_string(),
        ));
    }
    let host = cpal::default_host();
    let default_device = host.default_input_device();
    let default_name = default_device
        .as_ref()
        .and_then(|device| device.name().ok())
        .and_then(|name| trimmed_nonempty(&name));
    let mut devices: Vec<cpal::Device> = Vec::new();
    let mut available_names: Vec<String> = Vec::new();
    if let Ok(iter) = host.input_devices() {
        for device in iter {
            if let Ok(name) = device.name() {
                if let Some(trimmed) = trimmed_nonempty(&name) {
                    available_names.push(trimmed);
                    devices.push(device);
                }
            }
        }
    }
    let resolved = resolve_device_name(
        requested_device,
        &available_names,
        default_name.as_deref(),
    );
    let mut chosen: Option<cpal::Device> = None;
    if let Some(wanted) = resolved.as_deref() {
        if let Some(position) = available_names.iter().position(|name| name == wanted) {
            chosen = Some(devices.remove(position));
        }
    }
    let device = chosen.or(default_device).ok_or(VoiceoverError::NoDevice)?;
    let supported = device
        .default_input_config()
        .map_err(|error| VoiceoverError::DeviceUnavailable(error.to_string()))?;
    let config = supported.config();
    let sample_rate = config.sample_rate.0;
    let channels = config.channels;
    if sample_rate == 0 || channels == 0 {
        return Err(VoiceoverError::Io(format!(
            "audio device reported an invalid stream config ({sample_rate} Hz, {channels} channels)"
        )));
    }
    let device_name = device
        .name()
        .ok()
        .and_then(|name| trimmed_nonempty(&name))
        .or_else(|| resolved.clone());
    let stream = build_stream_for_format(
        &device,
        &config,
        supported.sample_format(),
        level.clone(),
        writer_slot.clone(),
        stream_error_slot.clone(),
    )?;
    stream
        .play()
        .map_err(|error| VoiceoverError::Io(error.to_string()))?;
    Ok((
        stream,
        CaptureStartedInfo {
            device_name,
            sample_rate,
            channels,
        },
    ))
}

/// Capture-thread loop: owns the live `cpal::Stream` (if any) and
/// services start/stop/shutdown commands in order. Dropping
/// `stream` is the stop mechanism; the callback closure (and its
/// writer-slot clone) goes with it.
fn run_capture_thread(
    commands: mpsc::Receiver<CaptureCommand>,
    level: CaptureLevelSlot,
    writer_slot: WavWriterSlot,
    stream_error_slot: StreamErrorSlot,
) {
    let mut stream: Option<cpal::Stream> = None;
    while let Ok(command) = commands.recv() {
        match command {
            CaptureCommand::Start {
                requested_device,
                reply,
            } => {
                stream.take();
                match build_and_play_input_stream(
                    requested_device.as_deref(),
                    &level,
                    &writer_slot,
                    &stream_error_slot,
                ) {
                    Ok((built, info)) => {
                        stream = Some(built);
                        let _ = reply.send(Ok(info));
                    }
                    Err(error) => {
                        let _ = reply.send(Err(error));
                    }
                }
            }
            CaptureCommand::StopStream { reply } => {
                stream.take();
                let _ = reply.send(());
            }
            CaptureCommand::Shutdown { reply } => {
                stream.take();
                let _ = reply.send(());
                break;
            }
        }
    }
}

/// Internal capture phase (the panel state machine mirrors this;
/// the backend guards it independently and returns
/// [`VoiceoverError::InvalidTransition`] on misuse).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CaptureMode {
    Idle,
    Monitoring,
    Recording,
}

/// Real [`CaptureBackend`] on cpal + hound (research Option A,
/// Phase 0+1): one input stream at the device's default config,
/// monitor = stream with samples discarded but level fed,
/// record = same stream with blocks forwarded to the WAV writer
/// thread, `stop` = finalize and report the written file.
///
/// The device argument of each trait start call wins over the
/// stored [`Self::device_name`]; `Some(..)` blank /
/// [`DEFAULT_DEVICE_NAME`] means system default *explicitly* (it
/// does not fall back to the stored name), while `None` uses the
/// stored name. Starting recording from monitoring reuses the live
/// stream on the monitor's device unless a *different* named device
/// is requested, in which case the stream is rebuilt on it.
///
/// Error mapping (research section 7): no audio host / device
/// config / stream-build failure -> `DeviceUnavailable`, no device
/// at all -> `NoDevice`, stream play / WAV writer / zero-frame take
/// -> `Io`, misuse (double-start, `stop` while idle/monitoring) ->
/// `InvalidTransition`. `cancel()` never panics, is a no-op when
/// idle, discards any partial WAV (best-effort delete).
pub struct CpalCaptureBackend {
    /// Stored device selection (trimmed; `None` = system default).
    /// A per-call trait argument overrides it (see the type docs).
    pub device_name: Option<String>,
    /// Explicit take *file* path for the next recording (see
    /// [`Self::set_output_path`]); wins over `take_output_directory`.
    take_output_path: Option<PathBuf>,
    /// Directory the next take file is allocated in (see
    /// [`Self::set_output_directory`]).
    take_output_directory: Option<PathBuf>,
    mode: CaptureMode,
    capture_tx: Option<mpsc::Sender<CaptureCommand>>,
    capture_handle: Option<std::thread::JoinHandle<()>>,
    writer_tx: Option<mpsc::Sender<Vec<i16>>>,
    writer_handle: Option<WavWriterHandle>,
    /// Callback-side writer sender; `Some` exactly while recording.
    writer_slot: WavWriterSlot,
    /// Smoothed RMS level store read by [`Self::monitor_level`].
    level: CaptureLevelSlot,
    /// First stream error reported by the callback, if any.
    stream_error_slot: StreamErrorSlot,
    active_device: Option<String>,
    active_path: Option<PathBuf>,
    active_sample_rate: u32,
    active_channels: u16,
}

impl Default for CpalCaptureBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl CpalCaptureBackend {
    /// Backend with no stored device (system default), no output
    /// path/directory, and no threads started yet (threads spawn
    /// lazily on the first start call).
    pub fn new() -> Self {
        Self {
            device_name: None,
            take_output_path: None,
            take_output_directory: None,
            mode: CaptureMode::Idle,
            capture_tx: None,
            capture_handle: None,
            writer_tx: None,
            writer_handle: None,
            writer_slot: Arc::new(Mutex::new(None)),
            level: Arc::new(Mutex::new(0.0)),
            stream_error_slot: Arc::new(Mutex::new(None)),
            active_device: None,
            active_path: None,
            active_sample_rate: 0,
            active_channels: 0,
        }
    }

    /// Backend with a stored device selection (trimmed in the
    /// [`VoiceoverPrefs::sanitized`] sense; blank / placeholder ->
    /// system default).
    pub fn with_device(device_name: impl Into<String>) -> Self {
        let name = device_name.into();
        let backend = Self {
            device_name: sanitized_device_name(Some(&name)),
            ..Self::new()
        };
        backend
    }

    /// Replace the stored device selection (`None` / blank /
    /// placeholder = system default).
    pub fn set_device_name(&mut self, device: Option<&str>) {
        self.device_name = sanitized_device_name(device);
    }

    /// Set the exact take file for the next recording. This is how
    /// the output path reaches the backend (the trait's
    /// `start_recording` carries no path). Parent directories are
    /// created at record start; an existing directory path is
    /// treated as a directory (a numbered take file is allocated in
    /// it). The take that `stop()` returns uses this path verbatim.
    pub fn set_output_path(&mut self, path: impl Into<PathBuf>) {
        self.take_output_path = Some(path.into());
    }

    /// Set the directory the next take file is allocated in
    /// (`take_file_name(next_take_number(..), "wav")` under it).
    /// Used only when no explicit file path is set.
    pub fn set_output_directory(&mut self, directory: impl Into<PathBuf>) {
        self.take_output_directory = Some(directory.into());
    }

    /// The explicitly configured take file, if any (see
    /// [`Self::set_output_path`]).
    pub fn output_path(&self) -> Option<&Path> {
        self.take_output_path.as_deref()
    }

    /// Current smoothed RMS meter level (`0.0..=1.0`) fed by the
    /// live stream; `0.0` while idle. This is the sampler the app
    /// passes to the panel: `&|_| backend.monitor_level()`.
    pub fn monitor_level(&self) -> f32 {
        sanitize_mic_level(*lock_mutex(&self.level))
    }

    /// First stream error reported by the cpal callback since the
    /// current start, if any. The app polls this once per frame and
    /// dispatches `FailWith`/`cancel` on `Some` (the trait has no
    /// error-push channel).
    pub fn stream_error(&self) -> Option<String> {
        lock_mutex(&self.stream_error_slot).clone()
    }

    pub fn is_monitoring(&self) -> bool {
        self.mode == CaptureMode::Monitoring
    }

    pub fn is_recording(&self) -> bool {
        self.mode == CaptureMode::Recording
    }

    /// Effective requested device for a trait start call: an
    /// explicit `Some(..)` argument sanitizes on its own (blank /
    /// placeholder = system default, stored name NOT consulted);
    /// `None` uses the stored [`Self::device_name`].
    fn effective_requested_device(&self, device: Option<&str>) -> Option<String> {
        match device {
            Some(value) => sanitized_device_name(Some(value)),
            None => self.device_name.clone(),
        }
    }

    /// Spawn the capture thread on first use (it then stays parked
    /// across takes until the backend is dropped).
    fn ensure_capture_thread(&mut self) -> Result<(), VoiceoverError> {
        if self.capture_tx.is_some() {
            return Ok(());
        }
        let (sender, receiver) = mpsc::channel::<CaptureCommand>();
        let level = self.level.clone();
        let writer_slot = self.writer_slot.clone();
        let stream_error_slot = self.stream_error_slot.clone();
        let handle = std::thread::spawn(move || {
            run_capture_thread(receiver, level, writer_slot, stream_error_slot)
        });
        self.capture_tx = Some(sender);
        self.capture_handle = Some(handle);
        Ok(())
    }

    /// Ask the capture thread to build + play a stream and wait for
    /// its verdict (device selection happens on that thread).
    fn start_stream(
        &mut self,
        requested_device: Option<String>,
    ) -> Result<CaptureStartedInfo, VoiceoverError> {
        self.ensure_capture_thread()?;
        let tx = self
            .capture_tx
            .clone()
            .ok_or_else(|| VoiceoverError::Io("capture thread is unavailable".to_string()))?;
        let (reply_tx, reply_rx) = mpsc::channel();
        tx.send(CaptureCommand::Start {
            requested_device,
            reply: reply_tx,
        })
        .map_err(|_| VoiceoverError::Io("capture thread is unavailable".to_string()))?;
        match reply_rx.recv() {
            Ok(result) => result,
            Err(_) => Err(VoiceoverError::Io(
                "capture thread stopped unexpectedly".to_string(),
            )),
        }
    }

    /// Stop forwarding samples, drop our writer sender, and have the
    /// capture thread drop the stream (acknowledged), so afterwards
    /// no callback sender clone can exist. Safe in every mode.
    fn stop_capture_stream(&mut self) {
        *lock_mutex(&self.writer_slot) = None;
        self.writer_tx = None;
        if let Some(tx) = self.capture_tx.clone() {
            let (reply_tx, reply_rx) = mpsc::channel();
            if tx.send(CaptureCommand::StopStream { reply: reply_tx }).is_ok() {
                let _ = reply_rx.recv();
            }
        }
    }

    /// Spawn the WAV writer for `path` and arm the callback slot so
    /// subsequent blocks are forwarded to it.
    fn open_wav_writer(&mut self, path: PathBuf, sample_rate: u32, channels: u16) {
        let (tx, handle) = spawn_wav_writer(path, wav_spec_pcm16(sample_rate, channels));
        *lock_mutex(&self.writer_slot) = Some(tx.clone());
        self.writer_tx = Some(tx);
        self.writer_handle = Some(handle);
    }

    /// Disarm the slot and join the writer thread, returning its
    /// sample count. Callers must have stopped the stream first
    /// (`stop_capture_stream`) so the writer's channel can drain.
    fn finish_wav_writer(&mut self) -> Result<u64, String> {
        *lock_mutex(&self.writer_slot) = None;
        self.writer_tx = None;
        match self.writer_handle.take() {
            Some(handle) => handle
                .join()
                .unwrap_or_else(|_| Err("WAV writer thread panicked".to_string())),
            None => Err("WAV writer thread is missing".to_string()),
        }
    }

    /// Resolve where the next take goes (see the type docs):
    /// explicit file path (existing directory = allocate inside),
    /// else explicit directory, else
    /// `<temp_dir>/openreel-voiceover`. Parent directories are
    /// created here so writer-thread creation cannot fail on a
    /// missing folder.
    fn recording_output_path(&self) -> Result<PathBuf, VoiceoverError> {
        if let Some(path) = &self.take_output_path {
            if !path.as_os_str().is_empty() {
                if path.is_dir() {
                    return allocate_take_path(path);
                }
                if let Some(parent) = path.parent() {
                    if !parent.as_os_str().is_empty() {
                        std::fs::create_dir_all(parent)?;
                    }
                }
                return Ok(path.clone());
            }
        }
        if let Some(directory) = &self.take_output_directory {
            if !directory.as_os_str().is_empty() {
                return allocate_take_path(directory);
            }
        }
        allocate_take_path(&std::env::temp_dir().join("openreel-voiceover"))
    }

    /// Shared teardown for `stop`/`cancel`: stop the stream, join
    /// the writer (its result is the caller's to use or discard),
    /// and reset every per-take field. Returns the writer result
    /// (`Err` when no writer was running).
    fn teardown(&mut self) -> Result<u64, String> {
        self.stop_capture_stream();
        let written = self.finish_wav_writer();
        self.mode = CaptureMode::Idle;
        self.active_path = None;
        self.active_device = None;
        self.active_sample_rate = 0;
        self.active_channels = 0;
        *lock_mutex(&self.level) = 0.0;
        written
    }
}

impl Drop for CpalCaptureBackend {
    /// Shut the capture thread down (dropping the stream) and join
    /// both threads. Never panics; a recording in flight at drop
    /// time is finalized by the writer join but its partial file is
    /// left on disk (drop has no `Result` to report through --
    /// callers that care call `cancel()` first).
    fn drop(&mut self) {
        *lock_mutex(&self.writer_slot) = None;
        self.writer_tx = None;
        if let Some(handle) = self.capture_handle.take() {
            if let Some(tx) = self.capture_tx.take() {
                let (reply_tx, reply_rx) = mpsc::channel();
                if tx.send(CaptureCommand::Shutdown { reply: reply_tx }).is_ok() {
                    let _ = reply_rx.recv();
                }
            }
            let _ = handle.join();
        }
        // The writer's senders are all gone now (slot cleared, our
        // tx dropped, and the stream -- hence the callback -- was
        // dropped by the shutdown above when a capture thread
        // existed; without one there can be no writer either).
        if let Some(handle) = self.writer_handle.take() {
            let _ = handle.join();
        }
    }
}

impl CaptureBackend for CpalCaptureBackend {
    /// Open the device for level monitoring only: the stream runs,
    /// samples are RMS-ed but discarded (no writer). From
    /// `Recording`/`Monitoring` this is `InvalidTransition` (use
    /// `stop`/`cancel` first -- a monitor request must never kill a
    /// take in flight).
    fn start_monitor(&mut self, device: Option<&str>) -> Result<(), VoiceoverError> {
        if self.mode != CaptureMode::Idle {
            return Err(VoiceoverError::InvalidTransition(format!(
                "start_monitor called while capture is {:?}",
                self.mode
            )));
        }
        *lock_mutex(&self.level) = 0.0;
        *lock_mutex(&self.stream_error_slot) = None;
        *lock_mutex(&self.writer_slot) = None;
        let requested = self.effective_requested_device(device);
        let info = self.start_stream(requested)?;
        self.active_device = info.device_name;
        self.active_sample_rate = info.sample_rate;
        self.active_channels = info.channels;
        self.mode = CaptureMode::Monitoring;
        Ok(())
    }

    /// Start capturing a take to WAV. From monitoring the live
    /// stream is reused (writer armed, no gap) unless a different
    /// named device is requested; from idle a stream is built
    /// first and the writer armed on its reply (at most the first
    /// callback buffer after `play` precedes the writer opening --
    /// device build/play latency dominates that window). The file
    /// path comes from the inherent output setters (see the type
    /// docs); parent directories are created before any thread
    /// starts.
    fn start_recording(&mut self, device: Option<&str>) -> Result<(), VoiceoverError> {
        if self.mode == CaptureMode::Recording {
            return Err(VoiceoverError::InvalidTransition(
                "start_recording called while already recording".to_string(),
            ));
        }
        let requested = self.effective_requested_device(device);
        if self.mode == CaptureMode::Monitoring {
            let restart_for_device =
                requested.is_some() && requested != self.active_device;
            if !restart_for_device {
                let path = self.recording_output_path()?;
                let sample_rate = self.active_sample_rate;
                let channels = self.active_channels;
                self.open_wav_writer(path.clone(), sample_rate, channels);
                self.active_path = Some(path);
                self.mode = CaptureMode::Recording;
                return Ok(());
            }
            // Different device explicitly requested: rebuild the
            // stream on it (fall through to the idle path).
            self.stop_capture_stream();
            self.mode = CaptureMode::Idle;
            self.active_device = None;
            self.active_sample_rate = 0;
            self.active_channels = 0;
        }
        let path = self.recording_output_path()?;
        *lock_mutex(&self.stream_error_slot) = None;
        let info = self.start_stream(requested)?;
        self.open_wav_writer(path.clone(), info.sample_rate, info.channels);
        self.active_path = Some(path);
        self.active_device = info.device_name;
        self.active_sample_rate = info.sample_rate;
        self.active_channels = info.channels;
        self.mode = CaptureMode::Recording;
        Ok(())
    }

    /// Finalize the take: stop the stream, join the WAV writer
    /// (header finalized), and return the finished take with
    /// duration = written frames / sample rate (frames counted in
    /// samples, never wall-clock). Zero frames is an `Io` failure
    /// and the empty file is deleted. While merely monitoring this
    /// releases the stream and returns `InvalidTransition`; while
    /// idle it is `InvalidTransition` with nothing released.
    fn stop(&mut self) -> Result<RecordedTake, VoiceoverError> {
        match self.mode {
            CaptureMode::Idle => Err(VoiceoverError::InvalidTransition(
                "stop called with no active capture".to_string(),
            )),
            CaptureMode::Monitoring => {
                let _ = self.teardown();
                Err(VoiceoverError::InvalidTransition(
                    "stop called while only monitoring; no take was recorded".to_string(),
                ))
            }
            CaptureMode::Recording => {
                let path = self.active_path.clone();
                let device = self.active_device.clone();
                let denominator =
                    u64::from(self.active_sample_rate) * u64::from(self.active_channels);
                let written = self.teardown();
                match written {
                    Err(message) => {
                        if let Some(path) = &path {
                            let _ = std::fs::remove_file(path);
                        }
                        Err(VoiceoverError::Io(message))
                    }
                    Ok(samples) => {
                        if samples == 0 || denominator == 0 {
                            if let Some(path) = &path {
                                let _ = std::fs::remove_file(path);
                            }
                            return Err(VoiceoverError::Io(EMPTY_TAKE_ERROR.to_string()));
                        }
                        match path {
                            Some(path) => Ok(RecordedTake::new(
                                path.display().to_string(),
                                samples as f64 / denominator as f64,
                                device,
                            )),
                            None => Err(VoiceoverError::Io(NO_OUTPUT_PATH_ERROR.to_string())),
                        }
                    }
                }
            }
        }
    }

    /// Discard any in-progress capture: stop the stream, join the
    /// writer, and delete the partial WAV (best-effort). Monitoring
    /// and idle are a clean no-op release; never panics.
    fn cancel(&mut self) {
        let partial = if self.mode == CaptureMode::Recording {
            self.active_path.clone()
        } else {
            None
        };
        let _ = self.teardown();
        *lock_mutex(&self.stream_error_slot) = None;
        if let Some(path) = partial {
            let _ = std::fs::remove_file(path);
        }
    }

    /// Enumerate input devices via the default host, marking the
    /// true system default. No audio host at all ->
    /// `DeviceUnavailable`; a failed device list -> `Io`; an empty
    /// list is `Ok(vec![])` (the trait's contract -- `NoDevice`
    /// surfaces at start time, and devices whose names cannot be
    /// read are skipped rather than failing the whole list).
    fn enumerate_devices(&self) -> Result<Vec<CaptureDevice>, VoiceoverError> {
        if cpal::available_hosts().is_empty() {
            return Err(VoiceoverError::DeviceUnavailable(
                "no audio host is available on this platform".to_string(),
            ));
        }
        let host = cpal::default_host();
        let default_name = host
            .default_input_device()
            .and_then(|device| device.name().ok())
            .and_then(|name| trimmed_nonempty(&name));
        match host.input_devices() {
            Ok(iter) => {
                let mut devices = Vec::new();
                for device in iter {
                    if let Ok(name) = device.name() {
                        if let Some(trimmed) = trimmed_nonempty(&name) {
                            let is_default =
                                default_name.as_deref() == Some(trimmed.as_str());
                            devices.push(CaptureDevice::new(trimmed, is_default));
                        }
                    }
                }
                Ok(devices)
            }
            Err(error) => Err(VoiceoverError::Io(error.to_string())),
        }
    }
}

// ---------------------------------------------------------------------------
// Backend probe helpers (T1208): presence/default-config check for the
// app seam. These borrow the same cpal enumerators as
// `CpalCaptureBackend` above (`cpal::available_hosts`, the default
// host's `input_devices` / `default_input_device`, and
// `default_input_config`) but never open a stream or record.
// ---------------------------------------------------------------------------

/// Snapshot of the usable default audio input reported by
/// [`probe_backend`]: the trimmed device name when the platform
/// provides one (`None` = system default / unreadable name), plus
/// the device's default-config sample rate (Hz) and channel count.
/// Both numbers are `> 0` on every `Ok` probe (a zero value is
/// reported as an `Err` instead).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackendProbe {
    /// Trimmed input device name, or `None` for the system default
    /// when the platform reports no usable name.
    pub device_name: Option<String>,
    /// Default-config sample rate in Hz.
    pub sample_rate: u32,
    /// Default-config channel count.
    pub channels: u16,
}

/// Probe the default audio input: whether any host/device is usable
/// and, if so, the default-config sample rate and channel count of
/// the device a capture would open. Device selection mirrors the
/// backend's start path ([`resolve_device_name`]): the system
/// default input when there is one, otherwise the first enumerated
/// input with a usable name.
///
/// This only enumerates devices and reads the default config -- it
/// does not open a stream and does not record. It must never panic:
/// every platform failure (no audio host, no input device, a failed
/// enumeration or config read, a zero sample rate/channel count)
/// comes back as a display-ready `Err(String)` instead.
pub fn probe_backend() -> Result<BackendProbe, String> {
    if cpal::available_hosts().is_empty() {
        return Err("no audio host is available on this platform".to_string());
    }
    let host = cpal::default_host();
    let default_device = host.default_input_device();
    let default_name = default_device
        .as_ref()
        .and_then(|device| device.name().ok())
        .and_then(|name| trimmed_nonempty(&name));
    let mut devices: Vec<cpal::Device> = Vec::new();
    let mut available_names: Vec<String> = Vec::new();
    let mut enumeration_error: Option<String> = None;
    match host.input_devices() {
        Ok(iter) => {
            for device in iter {
                if let Ok(name) = device.name() {
                    if let Some(trimmed) = trimmed_nonempty(&name) {
                        available_names.push(trimmed);
                        devices.push(device);
                    }
                }
            }
        }
        Err(error) => enumeration_error = Some(error.to_string()),
    }
    let resolved = resolve_device_name(None, &available_names, default_name.as_deref());
    let mut chosen: Option<cpal::Device> = None;
    if let Some(wanted) = resolved.as_deref() {
        if let Some(position) = available_names.iter().position(|name| name == wanted) {
            chosen = Some(devices.remove(position));
        }
    }
    let device = match chosen.or(default_device) {
        Some(device) => device,
        None => {
            return Err(enumeration_error.unwrap_or_else(|| "No input device".to_string()))
        }
    };
    let supported = device
        .default_input_config()
        .map_err(|error| error.to_string())?;
    let config = supported.config();
    let sample_rate = config.sample_rate.0;
    let channels = config.channels;
    if sample_rate == 0 || channels == 0 {
        return Err(format!(
            "audio device reported an invalid stream config ({sample_rate} Hz, {channels} channels)"
        ));
    }
    Ok(BackendProbe {
        device_name: device
            .name()
            .ok()
            .and_then(|name| trimmed_nonempty(&name))
            .or_else(|| resolved.clone()),
        sample_rate,
        channels,
    })
}

/// Whether the audio backend looks wired: a usable input device is
/// present ([`probe_backend`] succeeds). This is the value the app
/// assigns to the panel's `backend_wired` flag once the real
/// [`CpalCaptureBackend`] is held by the app, replacing a hard-coded
/// `false`.
///
/// Device presence is **not** record success: the device may still
/// be busy, denied, or fail mid-stream, so the caller must still
/// surface capture errors from the backend itself (the typed
/// [`VoiceoverError`] returned by the start/stop calls, and a
/// polled stream error while capturing) instead of treating
/// `backend_wired() == true` as "recording works".
pub fn backend_wired() -> bool {
    probe_backend().is_ok()
}

/// Enumerate input devices without holding a backend instance
/// (T2629): the free-function form of
/// [`CaptureBackend::enumerate_devices`] on a fresh
/// [`CpalCaptureBackend`] (cpal is already a dependency of this
/// module; no stream is opened). An empty list is `Ok(vec![])`;
/// platform failures are the backend's typed [`VoiceoverError`]s --
/// see the trait method for the full contract. Prefer the held
/// backend's own enumeration when one exists (the app's
/// `refresh_devices` path); this wrapper is for callers that only
/// need the device list/summary.
pub fn enumerate_input_devices() -> Result<Vec<CaptureDevice>, VoiceoverError> {
    CaptureBackend::enumerate_devices(&CpalCaptureBackend::new())
}

/// Human one-liner for the default input, for panel/status labels:
/// `"Default input: <name> (<rate>kHz, <channels>ch)"` -- e.g.
/// `"Default input: USB Mic (48kHz, 2ch)"`, or `"No input device"`
/// exactly when [`probe_backend`] fails. A present-but-unnamed
/// device falls back to [`DEFAULT_DEVICE_NAME`]; fractional-kHz
/// rates keep their fraction (`44100` -> `"44.1kHz"`). Never panics.
pub fn default_device_summary() -> String {
    match probe_backend() {
        Ok(probe) => summarize_backend_probe(&probe),
        Err(_) => "No input device".to_string(),
    }
}

/// Format a Hz sample rate as kHz with the exact fraction kept
/// (`48000` -> `"48"`, `44100` -> `"44.1"`, `11025` -> `"11.025"`).
fn format_sample_rate_khz(sample_rate: u32) -> String {
    let whole = sample_rate / 1000;
    let remainder = sample_rate % 1000;
    if remainder == 0 {
        return whole.to_string();
    }
    let fraction = format!("{remainder:03}");
    format!("{whole}.{}", fraction.trim_end_matches('0'))
}

/// Pure formatting core of [`default_device_summary`], split out so
/// the exact label shape is testable without audio hardware.
fn summarize_backend_probe(probe: &BackendProbe) -> String {
    let name = probe
        .device_name
        .as_deref()
        .map(|name| name.trim())
        .filter(|name| !name.is_empty())
        .unwrap_or(DEFAULT_DEVICE_NAME);
    format!(
        "Default input: {name} ({}kHz, {}ch)",
        format_sample_rate_khz(probe.sample_rate),
        probe.channels
    )
}

// ---------------------------------------------------------------------------
// Library-side recording helpers (T1483; VOICEOVER-RECORD-SPEC.md §4.4/§6/§8.3)
//
// These sequence the existing `CpalCaptureBackend` setters + trait calls
// for the app integrator (spec §4.4 `voiceover_start_recording`):
// `set_device_name`, then `set_output_directory`, then the trait
// `start_recording(device)`. The backend has no countdown or mute
// concept (spec §4.4/§7.6): the countdown is panel timing (call
// `start_recording` when the panel flips `Countdown -> Recording`, or
// directly for a zero-count-in start) and muting timeline playback is
// the caller's transport action. Both values are therefore only
// sanitized/carried through here, never slept on or applied to a
// transport this module does not own.
// ---------------------------------------------------------------------------

/// Sanitize a countdown/pre-roll in seconds for [`start_recording`]:
/// finite values clamp to `0.0..=5.0` ([`MAX_PRE_ROLL_SECONDS`]),
/// non-finite values become `0.0`. This is the `f64` mirror of the
/// prefs clamp [`clamp_countdown_sec`] (unlike [`clamp_pre_roll`], it
/// neither rounds nor defaults NaN to 3 s).
pub fn sanitize_countdown(countdown_sec: f64) -> f64 {
    if countdown_sec.is_finite() {
        countdown_sec.clamp(0.0, MAX_PRE_ROLL_SECONDS as f64)
    } else {
        0.0
    }
}

/// What a successful [`start_recording`] call started: the device the
/// backend actually opened (`active_device`; `None` = the system
/// default under an unreadable name, including the vanished-device
/// fallback of [`resolve_device_name`]), the effective output
/// directory, and the sanitized countdown / mute flag carried for
/// the caller (see the section docs -- the backend consumes neither).
#[derive(Debug, Clone, PartialEq)]
pub struct RecordingStart {
    /// Device actually opened, if the backend could name it.
    pub device_used: Option<String>,
    /// Directory take files are allocated in (the requested
    /// directory, or the backend default temp directory when the
    /// requested one was empty).
    pub output_directory: PathBuf,
    /// Countdown sanitized via [`sanitize_countdown`].
    pub countdown_sec: f64,
    /// Mute-playback-while-recording pref, carried verbatim for the
    /// caller's transport handling (spec §7.6).
    pub muted_while_recording: bool,
}

/// Start recording on `backend` into `output_directory`, following
/// the spec §4.4 sequence: store the device selection, clear any
/// sticky explicit output path so directory allocation wins (spec
/// §6 forbids `set_output_path` in v1 -- it is never cleared by
/// teardown and would overwrite the same file every take), set the
/// output directory, then call the trait
/// `CaptureBackend::start_recording` with the device argument
/// verbatim (the backend re-sanitizes blank/placeholder to the
/// system default and falls back to it once for a vanished mic).
///
/// `countdown_sec` is sanitized via [`sanitize_countdown`] and
/// `muted_while_recording` carried into [`RecordingStart`] only --
/// this helper neither waits out a countdown nor touches a
/// transport (see the section docs). A backend already monitoring
/// (warmed by the panel during its countdown) reuses its live
/// stream unless a different named device is requested.
///
/// Errors are the typed [`VoiceoverError`]'s `Display` string;
/// `VoiceoverError::code()` is not preserved, so a caller that
/// needs the stable code should drive the trait/backend directly
/// as in spec §4.4.
pub fn start_recording(
    backend: &mut CpalCaptureBackend,
    device_name: Option<&str>,
    output_directory: &Path,
    countdown_sec: f64,
    muted_while_recording: bool,
) -> Result<RecordingStart, String> {
    let countdown_sec = sanitize_countdown(countdown_sec);
    let output_directory = if output_directory.as_os_str().is_empty() {
        std::env::temp_dir().join("openreel-voiceover")
    } else {
        output_directory.to_path_buf()
    };
    backend.set_device_name(device_name);
    backend.take_output_path = None;
    backend.set_output_directory(output_directory.clone());
    CaptureBackend::start_recording(backend, device_name)
        .map_err(|error| error.to_string())?;
    Ok(RecordingStart {
        device_used: backend.active_device.clone(),
        output_directory,
        countdown_sec,
        muted_while_recording,
    })
}

/// Poll the backend's first stream error since the current start
/// (spec §8.3): a thin wrapper over
/// [`CpalCaptureBackend::stream_error`], which returns the cpal
/// error callback's `Display` string. The poll is non-consuming
/// (the slot is a clone, cleared by the next start/`cancel`), so
/// calling it every frame cannot double-fire after the caller's
/// `cancel()`. On `Some(msg)` the spec dispatch is `cancel()` plus
/// failing the panel with `VoiceoverError::DeviceUnavailable(msg)`.
pub fn recording_error_poll(backend: &CpalCaptureBackend) -> Option<String> {
    backend.stream_error()
}

/// Stop the take in progress on `backend` and return it (spec
/// §7.2, minus the panel repair dance, which is app-side).
///
/// Direct mapping of the trait `CaptureBackend::stop`: the
/// existing [`RecordedTake`] carries the written WAV as `path`
/// (a `String` -- wrap with `PathBuf::from(&take.path)` where a
/// `PathBuf` is needed), `duration_sec` as written frames per
/// sample rate (never wall-clock), and `device`. Errors are the
/// typed [`VoiceoverError`]'s `Display` string; on `Err` the
/// backend has already torn the stream down (and deleted a
/// zero-frame/failed WAV). Callers should poll
/// [`recording_error_poll`] before stopping (spec §7.2/§8.3) so a
/// stream that died mid-take is cancelled instead of finalized.
pub fn stop_recording(backend: &mut CpalCaptureBackend) -> Result<RecordedTake, String> {
    CaptureBackend::stop(backend).map_err(|error| error.to_string())
}

// ---------------------------------------------------------------------------
// State + events + pure transitions
// ---------------------------------------------------------------------------

/// Lifecycle of one voiceover take. Direct construction with dirty
/// values (negative/NaN times, blank message) is tolerated:
/// [`transition`] and [`VoiceoverState::sanitized`] clean it first.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum VoiceoverState {
    /// No take in progress, none recorded.
    #[default]
    Idle,
    /// Microphone open for level checking ("Check level"); the meter
    /// is live but nothing is recorded. Web phase `monitoring`.
    Monitoring,
    /// Pre-roll countdown running; `Tick` decrements `remaining_sec`
    /// and recording begins at 0. Web phase `countdown`.
    Countdown {
        /// Seconds of countdown left (`>= 0` after sanitizing).
        remaining_sec: f64,
        /// Where/when the upcoming take records (see [`punch_plan`]).
        plan: PunchPlan,
    },
    /// Capturing now; `elapsed_sec` is seconds since Record (starts 0).
    Recording {
        /// Seconds recorded so far (`>= 0` after sanitizing).
        elapsed_sec: f64,
    },
    /// Capture finished; importing/placing the take is in flight.
    /// Web phase `saving`. Entered via `BeginSaving`, left via
    /// `Saved` (-> `Recorded`) or `Fail` (-> `Error`).
    Saving {
        /// File the capture backend wrote.
        path: PathBuf,
        /// Take length in seconds.
        duration_sec: f64,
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

impl VoiceoverState {
    /// Clean copy: times sanitized to `>= 0`, blank error message
    /// replaced with [`DEFAULT_ERROR_MESSAGE`].
    pub fn sanitized(&self) -> Self {
        match self {
            Self::Idle => Self::Idle,
            Self::Monitoring => Self::Monitoring,
            Self::Countdown {
                remaining_sec,
                plan,
            } => Self::Countdown {
                remaining_sec: sanitize_seconds(*remaining_sec),
                plan: plan.sanitized(),
            },
            Self::Recording { elapsed_sec } => Self::Recording {
                elapsed_sec: sanitize_seconds(*elapsed_sec),
            },
            Self::Saving {
                path,
                duration_sec,
            } => Self::Saving {
                path: path.clone(),
                duration_sec: sanitize_seconds(*duration_sec),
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

    pub fn is_monitoring(&self) -> bool {
        matches!(self, Self::Monitoring)
    }

    pub fn is_countdown(&self) -> bool {
        matches!(self, Self::Countdown { .. })
    }

    pub fn is_recording(&self) -> bool {
        matches!(self, Self::Recording { .. })
    }

    pub fn is_saving(&self) -> bool {
        matches!(self, Self::Saving { .. })
    }

    /// Whether the live meter should sample: `Monitoring`,
    /// `Countdown`, or `Recording` (web: meter active in exactly
    /// those phases; off in idle/saving).
    pub fn is_meter_live(&self) -> bool {
        matches!(
            self,
            Self::Monitoring | Self::Countdown { .. } | Self::Recording { .. }
        )
    }

    /// Countdown seconds left, when counting down.
    pub fn remaining_countdown_sec(&self) -> Option<f64> {
        match self {
            Self::Countdown { remaining_sec, .. } => Some(sanitize_seconds(*remaining_sec)),
            _ => None,
        }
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
/// `Reset` / `StartMonitor` are the panel buttons; `Tick` advances
/// the countdown/recording clocks and `Fail` / `FailWith` report a
/// capture-backend failure.
#[derive(Debug, Clone, PartialEq)]
pub enum VoiceoverEvent {
    /// Start (from `Idle`/`Monitoring`/`Recorded`/`Error`) or ignore
    /// (while already `Recording`/`Countdown`/`Saving` -- it never
    /// restarts or interrupts the take in flight).
    Record,
    /// Open the input for level checking: `Idle -> Monitoring`.
    /// Ignored in every other state.
    StartMonitor,
    /// Close the level check: `Monitoring -> Idle`. Ignored elsewhere
    /// (closing the panel stops a monitor, never a recording).
    StopMonitor,
    /// Begin the pre-roll countdown from `Idle`/`Monitoring`/
    /// `Recorded`/`Error`: `-> Countdown` when `remaining_sec > 0`,
    /// straight to `Recording` when it sanitizes to 0 (zero pre-roll).
    /// Ignored from `Recording`/`Countdown`/`Saving`.
    BeginCountdown {
        /// Countdown length in seconds (sanitized; `0` = no count-in).
        remaining_sec: f64,
        /// Where/when the upcoming take records (see [`punch_plan`]).
        plan: PunchPlan,
    },
    /// Finish the take: the capture backend supplies the file it wrote
    /// and its length. Only valid from `Recording`; from `Countdown`
    /// it behaves as `Cancel` (web: stop during countdown = cancel).
    /// Legacy direct path to `Recorded` -- see `BeginSaving`.
    Stop {
        /// Written take file; empty becomes [`NO_OUTPUT_PATH_ERROR`].
        path: PathBuf,
        /// Take length in seconds; `<= 0`/non-finite falls back to the
        /// elapsed recording time, and if that is also `0` the take is
        /// reported [`EMPTY_TAKE_ERROR`].
        duration_sec: f64,
    },
    /// Finish capture and enter the save/place phase:
    /// `Recording -> Saving`, with the same path/duration validation
    /// as `Stop`. Ignored elsewhere.
    BeginSaving {
        /// Written take file; empty becomes [`NO_OUTPUT_PATH_ERROR`].
        path: PathBuf,
        /// Take length in seconds (same fallback as `Stop`).
        duration_sec: f64,
    },
    /// The save/place finished: `Saving -> Recorded` carrying the
    /// `BeginSaving` payload. Ignored elsewhere.
    Saved,
    /// Discard the in-progress capture (`Recording`/`Countdown`/
    /// `Monitoring -> Idle`) or dismiss the error (`Error -> Idle`).
    /// Ignored in `Idle`/`Recorded`/`Saving` (a finished take has no
    /// in-progress recording to cancel -- use `Reset`; a save in
    /// flight finishes or fails, it is not cancellable here).
    Cancel,
    /// Back to `Idle` from any state, discarding take/error.
    Reset,
    /// Advance the clock by `dt_sec` (invalid values count as `0`).
    /// In `Recording` it advances elapsed; in `Countdown` it counts
    /// down and transitions to `Recording` at `<= 0`. Else ignored.
    Tick {
        /// Frame delta in seconds.
        dt_sec: f64,
    },
    /// Capture failed with `message` (blank becomes
    /// [`DEFAULT_ERROR_MESSAGE`]). Valid from any capture phase and
    /// `Error` (replaces the message); ignored from `Recorded` so a
    /// late device error cannot destroy a finished take.
    Fail {
        /// Human-readable failure description from the backend.
        message: String,
    },
    /// Capture failed with a typed [`VoiceoverError`]; the error
    /// state's message is its `Display` text. Same reachability as
    /// `Fail` (ignored from `Recorded`).
    FailWith {
        /// Typed failure from the capture backend.
        error: VoiceoverError,
    },
}

/// Pure state transition: apply `event` to `state` and return the next
/// state. No I/O, no clock, no globals -- same inputs, same output.
///
/// The input state is sanitized first (see
/// [`VoiceoverState::sanitized`]). Invalid transitions are ignored:
/// the (sanitized) state is returned unchanged. The full table is in
/// the module docs.
/// Validate a finished take (`Stop`/`BeginSaving` payload): empty
/// path -> [`NO_OUTPUT_PATH_ERROR`]; non-positive reported duration
/// falls back to the elapsed recording clock, and if that is also 0
/// -> [`EMPTY_TAKE_ERROR`]. Shared by both events so the legacy and
/// two-step save paths validate identically.
fn validate_finished_take(
    path: PathBuf,
    duration_sec: f64,
    elapsed_sec: f64,
) -> Result<ValidatedTake, &'static str> {
    if path.as_os_str().is_empty() {
        return Err(NO_OUTPUT_PATH_ERROR);
    }
    let duration_sec = sanitize_seconds(duration_sec);
    let duration_sec = if duration_sec > 0.0 {
        duration_sec
    } else {
        elapsed_sec
    };
    if duration_sec > 0.0 {
        Ok((path, duration_sec))
    } else {
        Err(EMPTY_TAKE_ERROR)
    }
}

/// Validated finished-take payload from [`validate_finished_take`]:
/// the output path paired with its positive duration in seconds.
type ValidatedTake = (PathBuf, f64);

pub fn transition(state: VoiceoverState, event: VoiceoverEvent) -> VoiceoverState {
    let state = state.sanitized();
    match event {
        VoiceoverEvent::Reset => VoiceoverState::Idle,
        VoiceoverEvent::Record => match state {
            // Busy phases: ignore, never restart/interrupt the take.
            VoiceoverState::Recording { .. }
            | VoiceoverState::Countdown { .. }
            | VoiceoverState::Saving { .. } => state,
            _ => VoiceoverState::Recording { elapsed_sec: 0.0 },
        },
        VoiceoverEvent::StartMonitor => match state {
            VoiceoverState::Idle => VoiceoverState::Monitoring,
            other => other,
        },
        VoiceoverEvent::StopMonitor => match state {
            VoiceoverState::Monitoring => VoiceoverState::Idle,
            other => other,
        },
        VoiceoverEvent::BeginCountdown {
            remaining_sec,
            plan,
        } => match state {
            VoiceoverState::Recording { .. }
            | VoiceoverState::Countdown { .. }
            | VoiceoverState::Saving { .. } => state,
            _ => {
                let remaining_sec = sanitize_seconds(remaining_sec);
                if remaining_sec > 0.0 {
                    VoiceoverState::Countdown {
                        remaining_sec,
                        plan: plan.sanitized(),
                    }
                } else {
                    // Zero pre-roll starts immediately (web:
                    // `startAfterMs <= 0` -> beginRecording at once).
                    VoiceoverState::Recording { elapsed_sec: 0.0 }
                }
            }
        },
        VoiceoverEvent::Cancel => match &state {
            VoiceoverState::Monitoring
            | VoiceoverState::Countdown { .. }
            | VoiceoverState::Recording { .. }
            | VoiceoverState::Error { .. } => VoiceoverState::Idle,
            _ => state,
        },
        VoiceoverEvent::Stop {
            path,
            duration_sec,
        } => match state {
            VoiceoverState::Recording { elapsed_sec } => {
                match validate_finished_take(path, duration_sec, elapsed_sec) {
                    Ok((path, duration_sec)) => VoiceoverState::Recorded {
                        path,
                        duration_sec,
                    },
                    Err(message) => VoiceoverState::Error {
                        message: message.to_string(),
                    },
                }
            }
            // Web: stop during the countdown is a cancel.
            VoiceoverState::Countdown { .. } => VoiceoverState::Idle,
            other => other,
        },
        VoiceoverEvent::BeginSaving {
            path,
            duration_sec,
        } => match state {
            VoiceoverState::Recording { elapsed_sec } => {
                match validate_finished_take(path, duration_sec, elapsed_sec) {
                    Ok((path, duration_sec)) => VoiceoverState::Saving {
                        path,
                        duration_sec,
                    },
                    Err(message) => VoiceoverState::Error {
                        message: message.to_string(),
                    },
                }
            }
            other => other,
        },
        VoiceoverEvent::Saved => match state {
            VoiceoverState::Saving {
                path,
                duration_sec,
            } => VoiceoverState::Recorded {
                path,
                duration_sec,
            },
            other => other,
        },
        VoiceoverEvent::Tick { dt_sec } => match state {
            VoiceoverState::Recording { elapsed_sec } => VoiceoverState::Recording {
                elapsed_sec: elapsed_sec + sanitize_seconds(dt_sec),
            },
            VoiceoverState::Countdown {
                remaining_sec,
                plan,
            } => {
                let remaining_sec = remaining_sec - sanitize_seconds(dt_sec);
                if remaining_sec > 0.0 {
                    VoiceoverState::Countdown {
                        remaining_sec,
                        plan,
                    }
                } else {
                    VoiceoverState::Recording { elapsed_sec: 0.0 }
                }
            }
            other => other,
        },
        VoiceoverEvent::Fail { message } => match state {
            // A finished take survives a late device failure.
            VoiceoverState::Recorded { .. } => state,
            _ => VoiceoverState::Error {
                message: sanitize_message(&message),
            },
        },
        VoiceoverEvent::FailWith { error } => match state {
            VoiceoverState::Recorded { .. } => state,
            _ => VoiceoverState::Error {
                message: sanitize_message(&error.to_string()),
            },
        },
    }
}

// ---------------------------------------------------------------------------
// Microphone level meter (sampler injected; fake signal for UI dev)
// ---------------------------------------------------------------------------

/// Current meter level for `state`, sampled from `sampler`.
///
/// The sampler receives the recording elapsed seconds (`0.0` in
/// `Monitoring`/`Countdown`, which have no elapsed clock) and returns
/// a linear level. It is only called while the meter is live --
/// `Monitoring`, `Countdown`, or `Recording` (a real backend's
/// RMS/peak of the live stream); in every other state (including
/// `Saving`) the level is `0.0` and the sampler is not called at all.
/// The returned value is clamped via [`sanitize_mic_level`].
pub fn mic_level_for_state(state: &VoiceoverState, sampler: &dyn Fn(f64) -> f32) -> f32 {
    match state {
        VoiceoverState::Recording { elapsed_sec } => {
            sanitize_mic_level(sampler(sanitize_seconds(*elapsed_sec)))
        }
        VoiceoverState::Monitoring | VoiceoverState::Countdown { .. } => {
            sanitize_mic_level(sampler(0.0))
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
/// as `0`. The real sampler is [`CpalCaptureBackend::monitor_level`]
/// (app wiring is the integrator wave; this fake stays for UI dev).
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
/// [`VoiceoverState`], the input-device name (plus the enumerated
/// device list, see [`Self::refresh_devices`]), the last sampled meter
/// level, where the next/current take file belongs, the remembered
/// preferences, and the takes recorded this session.
#[derive(Debug, Clone, PartialEq)]
pub struct VoiceoverPanelState {
    /// Take lifecycle state (see [`transition`]).
    pub state: VoiceoverState,
    /// Input device name. Blank/whitespace means "system default"
    /// (see [`Self::effective_device_name`]). Free text until a
    /// backend enumerates devices ([`Self::refresh_devices`]): once
    /// `devices` is non-empty the panel picks from that list plus a
    /// System default (`None`) entry instead (selection writes back
    /// here via [`Self::set_device_name_option`]);
    /// kept in sync into `prefs.device_name` by [`Self::sanitize`].
    pub device_name: String,
    /// Input devices from the last successful [`Self::refresh_devices`],
    /// in the backend's order (never sorted/filtered here). Empty
    /// until the first successful refresh, and also after a refresh
    /// that successfully enumerated zero devices. See
    /// [`Self::device_names`].
    pub devices: Vec<CaptureDevice>,
    /// Failure of the last [`Self::refresh_devices`], if any. Set on
    /// `Err` (the previous `devices` list is kept intact) and cleared
    /// on the next success. There was no pre-existing device-error
    /// field on the panel, so this is the record of the failure; it
    /// deliberately does **not** drive the lifecycle state into
    /// `Error` -- a failed refresh is not a failed take.
    pub devices_error: Option<VoiceoverError>,
    /// Last meter sample in `0.0..=1.0`; refreshed by [`Self::tick`]
    /// and by the panel renderer, `0.0` whenever the meter is not
    /// live (`Monitoring`/`Countdown`/`Recording`).
    pub mic_level: f32,
    /// Destination file for the current/next take, set by the
    /// integrator (e.g. a generated name in the project media folder).
    /// The panel's Stop button uses it; `None` means no backend has
    /// claimed the take (see [`CAPTURE_NOT_WIRED_ERROR`]). Callers
    /// driving a real backend can ignore this field and dispatch
    /// [`VoiceoverEvent::Stop`] with the actual written path instead.
    pub output_path: Option<PathBuf>,
    /// Remembered preferences (countdown, mute, target track, ...).
    pub prefs: VoiceoverPrefs,
    /// Takes finished this session, oldest first. A take is appended
    /// automatically whenever the state machine enters `Recorded`
    /// (via `Stop` or `BeginSaving`+`Saved`); [`Self::add_take`]
    /// records externally produced takes. Survives `Reset`.
    pub takes: Vec<RecordedTake>,
    /// Whether the app has wired a real [`CaptureBackend`] (held by
    /// the app, not here -- see the module docs). `false` (default)
    /// keeps the panel honest: Stop without `output_path` still
    /// reports [`CAPTURE_NOT_WIRED_ERROR`].
    pub backend_wired: bool,
    /// Timeline playhead the next take starts from, set by the
    /// integrator/transport each frame; `0.0` until wired.
    pub playhead_sec: f64,
    /// Timeline punch-In mark; `None` = no punch mark set.
    pub punch_in_sec: Option<f64>,
    /// Timeline punch-Out mark; `None` = no punch mark set.
    pub punch_out_sec: Option<f64>,
    /// Punch-in gate settings (T1671; see [`PunchSettings`],
    /// `should_record_at`, `punch_auto_stop_at`). Default
    /// disabled: recording is not playhead-gated. The integrator
    /// sets this from the same timeline marks held in
    /// `punch_in_sec`/`punch_out_sec` (which feed [`punch_plan`]);
    /// the transport playhead feed that drives the gate each frame
    /// is app wiring (follow-up, see `should_record_at`).
    pub punch: PunchSettings,
    /// Timeline duration bounding the punch plan; `0.0` (or invalid)
    /// means unknown/unbounded (see [`punch_plan`]).
    pub timeline_duration_sec: f64,
    /// Per-frame punch-boundary detector (see
    /// [`PunchCrossingTracker`]). The integrator installs the take's
    /// plan via `punch_crossing_tracker.set_plan(...)` and polls
    /// [`Self::observe_playhead`] each frame. Polling alone never
    /// changes the lifecycle state: on
    /// [`PunchCrossing::ReachedPunchOut`] (see [`is_auto_stop`]) the
    /// integrator stops the backend and dispatches the existing
    /// Stop/`BeginSaving` path itself.
    pub punch_crossing_tracker: PunchCrossingTracker,
}

impl Default for VoiceoverPanelState {
    fn default() -> Self {
        Self {
            state: VoiceoverState::Idle,
            device_name: DEFAULT_DEVICE_NAME.to_string(),
            devices: Vec::new(),
            devices_error: None,
            mic_level: 0.0,
            output_path: None,
            prefs: VoiceoverPrefs::default(),
            takes: Vec::new(),
            backend_wired: false,
            playhead_sec: 0.0,
            punch_in_sec: None,
            punch_out_sec: None,
            punch: PunchSettings::default(),
            timeline_duration_sec: 0.0,
            punch_crossing_tracker: PunchCrossingTracker::new(),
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

    /// Set the countdown/pre-roll pref (clamped `0.0..=5.0`).
    pub fn set_countdown_sec(&mut self, countdown_sec: f32) {
        self.prefs.countdown_sec = clamp_countdown_sec(countdown_sec);
    }

    /// Mark whether the app has wired a real [`CaptureBackend`]
    /// (see the field docs; the panel itself never drives one).
    pub fn set_backend_wired(&mut self, wired: bool) {
        self.backend_wired = wired;
    }

    /// Set the input-device name (trimmed; blank becomes
    /// [`DEFAULT_DEVICE_NAME`]), mirrored into `prefs.device_name`
    /// (`None` for the system default).
    pub fn set_device_name(&mut self, device_name: impl Into<String>) {
        let name = device_name.into();
        self.device_name = if name.trim().is_empty() {
            DEFAULT_DEVICE_NAME.to_string()
        } else {
            name.trim().to_string()
        };
        self.sync_prefs_device();
    }

    /// Set the input device from the picker draft (T2362): the
    /// `Option` form of [`Self::set_device_name`], mirroring the
    /// settings setters (`set_audio_output_device` /
    /// `set_voiceover_device`). `None` -- and likewise a blank or
    /// [`DEFAULT_DEVICE_NAME`] placeholder value, via
    /// `sanitized_device_name` -- selects the system default: the
    /// panel stores [`DEFAULT_DEVICE_NAME`] and `prefs.device_name`
    /// becomes `None`, which is the field the recording start paths
    /// read (`prefs.device_name` handed to
    /// `CaptureBackend::start_monitor` / `start_recording`).
    pub fn set_device_name_option(&mut self, device: Option<&str>) {
        match sanitized_device_name(device) {
            Some(name) => self.set_device_name(name),
            None => self.set_device_name(DEFAULT_DEVICE_NAME),
        }
    }

    /// Mirror the (possibly directly edited) `device_name` field into
    /// `prefs.device_name`: blank or exactly [`DEFAULT_DEVICE_NAME`]
    /// means the system default (`None`).
    fn sync_prefs_device(&mut self) {
        let trimmed = self.device_name.trim();
        self.prefs.device_name = if trimmed.is_empty() || trimmed == DEFAULT_DEVICE_NAME {
            None
        } else {
            Some(trimmed.to_string())
        };
    }

    /// Device to attribute a finished take to: `None` for the system
    /// default microphone, else the effective device name.
    fn take_device(&self) -> Option<String> {
        let effective = self.effective_device_name();
        if effective == DEFAULT_DEVICE_NAME {
            None
        } else {
            Some(effective.to_string())
        }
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

    /// Refresh [`Self::devices`] from `backend`'s enumeration
    /// ([`CaptureBackend::enumerate_devices`]); returns the number of
    /// devices now stored.
    ///
    /// Defined semantics:
    ///
    /// - `Ok(devices)`: the stored list is **replaced** wholesale
    ///   (backend order preserved verbatim -- no sorting, deduping,
    ///   or filtering), [`Self::devices_error`] is cleared, and
    ///   `Ok(count)` is returned. An empty enumeration is `Ok(0)`
    ///   with an empty stored list, **not** an error. The current
    ///   selection ([`Self::device_name`] / `prefs.device_name`) is
    ///   not auto-changed: picking a device stays an explicit user
    ///   action (panel picker / [`Self::set_device_name`]).
    /// - `Err(error)`: the previous `devices` list is kept intact,
    ///   the failure is recorded in [`Self::devices_error`], and the
    ///   error is returned. The lifecycle state is untouched, so a
    ///   failed refresh can never destroy a take in flight; an
    ///   integrator that wants it treated as a capture failure can
    ///   dispatch [`VoiceoverEvent::FailWith`] itself.
    pub fn refresh_devices(
        &mut self,
        backend: &dyn CaptureBackend,
    ) -> Result<usize, VoiceoverError> {
        match backend.enumerate_devices() {
            Ok(devices) => {
                let count = devices.len();
                self.devices = devices;
                self.devices_error = None;
                Ok(count)
            }
            Err(error) => {
                self.devices_error = Some(error.clone());
                Err(error)
            }
        }
    }

    /// Names of the currently stored devices ([`Self::devices`]), in
    /// stored (backend) order; empty when nothing was enumerated.
    pub fn device_names(&self) -> Vec<String> {
        self.devices.iter().map(|device| device.name.clone()).collect()
    }

    /// Re-sanitize in place: state cleaned (see
    /// [`VoiceoverState::sanitized`]), meter level clamped, prefs
    /// cleaned, timeline position/duration and punch settings
    /// sanitized, and the device
    /// name mirrored into `prefs.device_name`. The `device_name`
    /// text itself is left alone so typing is never fought mid-edit;
    /// use [`Self::effective_device_name`] for display/backend use.
    /// The enumerated `devices` list and `devices_error` are likewise
    /// left alone (only [`Self::refresh_devices`] changes them).
    pub fn sanitize(&mut self) {
        self.state = self.state.sanitized();
        self.mic_level = sanitize_mic_level(self.mic_level);
        self.prefs.sanitize();
        self.playhead_sec = sanitize_seconds(self.playhead_sec);
        self.punch.sanitize();
        self.timeline_duration_sec = sanitize_seconds(self.timeline_duration_sec);
        self.sync_prefs_device();
    }

    /// Apply one event via the pure [`transition`] reducer. The meter
    /// level is cleared whenever the result is not meter-live
    /// (`Monitoring`/`Countdown`/`Recording`). Entering `Recorded`
    /// from any other state appends the finished take to
    /// [`Self::takes`] (see [`Self::add_take`]).
    pub fn apply(&mut self, event: VoiceoverEvent) {
        let was_recorded = self.state.is_recorded();
        self.state = transition(std::mem::take(&mut self.state), event);
        if !self.state.is_meter_live() {
            self.mic_level = 0.0;
        }
        if !was_recorded && self.state.is_recorded() {
            if let (Some(path), Some(duration_sec)) = (
                self.state.recorded_path().map(|p| p.display().to_string()),
                self.state.recorded_duration_sec(),
            ) {
                // `was_recorded` is false here, so this cannot be a
                // re-entry for a take already listed via Stop/Saved.
                let take = RecordedTake {
                    path,
                    duration_sec,
                    device: self.take_device(),
                };
                self.takes.push(take);
            }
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

    /// `FailWith` event: typed backend failure (see
    /// [`VoiceoverEvent::FailWith`]); the state keeps its Display text.
    pub fn fail_with(&mut self, error: VoiceoverError) {
        self.apply(VoiceoverEvent::FailWith { error });
    }

    /// `StartMonitor` event ("Check level", see
    /// [`VoiceoverEvent::StartMonitor`]).
    pub fn start_monitor(&mut self) {
        self.apply(VoiceoverEvent::StartMonitor);
    }

    /// `StopMonitor` event (see [`VoiceoverEvent::StopMonitor`]).
    pub fn stop_monitor(&mut self) {
        self.apply(VoiceoverEvent::StopMonitor);
    }

    /// `BeginCountdown` event with an explicit plan (see
    /// [`VoiceoverEvent::BeginCountdown`]).
    pub fn begin_countdown(&mut self, remaining_sec: f64, plan: PunchPlan) {
        self.apply(VoiceoverEvent::BeginCountdown {
            remaining_sec,
            plan,
        });
    }

    /// Start a take the panel way (what the Record button does):
    /// with the configured countdown when `prefs.countdown_sec > 0`
    /// -- the [`punch_plan`] resolved from the integrator-set
    /// playhead/punch marks/timeline duration -- else the direct
    /// [`Self::record`] shortcut. Ignored by the reducer from the
    /// busy phases (`Recording`/`Countdown`/`Saving`).
    pub fn start_take(&mut self) {
        let countdown_sec = self.prefs.effective_countdown_sec();
        if countdown_sec > 0.0 {
            let plan = punch_plan(
                self.playhead_sec,
                self.punch_in_sec,
                self.punch_out_sec,
                self.timeline_duration_sec,
            );
            self.begin_countdown(countdown_sec as f64, plan);
        } else {
            self.record();
        }
    }

    /// Begin a validated punch-in take (T2629): the record-while-
    /// playing entry point. Computes [`plan_punch_in_start`] first;
    /// on refusal (`Err`, a typed [`VoiceoverError::InvalidTransition`]
    /// via [`PunchInRefusal::to_error`]) **nothing is mutated** -- no
    /// state, punch settings, marks, or tracker plan change. A busy
    /// panel (`Countdown`/`Recording`/`Saving`) refuses with
    /// [`PunchInRefusal::AlreadyInProgress`] before planning.
    ///
    /// On success: syncs `playhead_sec`/`timeline_duration_sec` and
    /// the punch marks/settings from the request, installs the plan
    /// in the [`PunchCrossingTracker`], and enters `Countdown` for
    /// the plan's (web-rounded) pre-roll -- or `Recording` directly
    /// at zero pre-roll, like `BeginCountdown` with `0`. Returns the
    /// [`PunchInStartPlan`] for the app's transport sync.
    ///
    /// App wiring (follow-up, not in this module): on `Ok(plan)`,
    /// seek the transport to `plan.seek_to_sec`, play after
    /// `plan.play_after_delay_ms`, and drive the backend off the
    /// panel transitions as today (monitor warm in `Countdown`,
    /// `start_recording` on `Recording` entry); each frame call
    /// [`Self::sync_punch_in_playhead`] and, on `AutoStop`, run the
    /// normal stop/save/place flow, on `Refused(..)` cancel the
    /// backend, seek back to `plan.original_playhead_sec`, and
    /// cancel/fail the panel. Placement of the finished take uses
    /// `plan.placement_start_sec` (or `placement_for_take*` with the
    /// synced punch settings).
    pub fn try_begin_punch_in(
        &mut self,
        request: &PunchInRequest,
    ) -> Result<PunchInStartPlan, VoiceoverError> {
        if matches!(
            self.state,
            VoiceoverState::Countdown { .. }
                | VoiceoverState::Recording { .. }
                | VoiceoverState::Saving { .. }
        ) {
            return Err(PunchInRefusal::AlreadyInProgress.to_error());
        }
        let plan = plan_punch_in_start(request).map_err(|refusal| refusal.to_error())?;
        self.playhead_sec = sanitize_seconds(request.playhead_sec);
        self.timeline_duration_sec = sanitize_seconds(request.timeline_duration_sec);
        self.punch_in_sec = request.punch_in_sec.map(sanitize_seconds);
        self.punch_out_sec = request.punch_out_sec.map(sanitize_seconds);
        self.punch = PunchSettings::new(
            request.punch_enabled,
            request.punch_in_sec.map(sanitize_seconds).unwrap_or(0.0),
            request.punch_out_sec.map(sanitize_seconds).unwrap_or(0.0),
        );
        self.punch_crossing_tracker
            .set_plan(Some(plan.punch_plan.clone()));
        if plan.record_plan.pre_roll_sec > 0.0 {
            self.begin_countdown(plan.record_plan.pre_roll_sec, plan.punch_plan.clone());
        } else {
            self.record();
        }
        Ok(plan)
    }

    /// Per-frame punch-in playhead sync (T2629): store this frame's
    /// playhead/timeline (a non-finite playhead keeps the stored
    /// one) and return [`punch_in_playhead_action`] for the current
    /// state -- the `Countdown` state's embedded plan while counting
    /// down, the installed tracker plan while `Recording` (the
    /// `Recording` state carries no plan), else `None` (unpunched).
    ///
    /// This never changes the lifecycle state and never feeds the
    /// [`PunchCrossingTracker`] (call [`Self::observe_playhead`]
    /// separately for edge crossings); on `AutoStop` the app runs
    /// its stop/save/place flow, on `Refused(..)` it cancels the
    /// backend and restores the start plan's original playhead.
    pub fn sync_punch_in_playhead(
        &mut self,
        playhead_sec: f64,
        playback_playing: bool,
        timeline_duration_sec: f64,
    ) -> PunchInPlayheadAction {
        if playhead_sec.is_finite() {
            self.playhead_sec = sanitize_seconds(playhead_sec);
        }
        self.timeline_duration_sec = sanitize_seconds(timeline_duration_sec);
        let plan = match &self.state {
            VoiceoverState::Countdown { plan, .. } => Some(plan.clone()),
            _ => self.punch_crossing_tracker.plan.clone(),
        };
        punch_in_playhead_action(
            &self.state,
            plan.as_ref(),
            playhead_sec,
            playback_playing,
            timeline_duration_sec,
        )
    }

    /// `BeginSaving` event: capture finished, save/place in flight
    /// (see [`VoiceoverEvent::BeginSaving`]).
    pub fn begin_saving(&mut self, path: impl Into<PathBuf>, duration_sec: f64) {
        self.apply(VoiceoverEvent::BeginSaving {
            path: path.into(),
            duration_sec,
        });
    }

    /// `Saved` event: save/place finished -> `Recorded`, appending
    /// the take to [`Self::takes`] (see [`VoiceoverEvent::Saved`]).
    pub fn finish_saving(&mut self) {
        self.apply(VoiceoverEvent::Saved);
    }

    /// Record an externally produced take in the takes list
    /// (duration sanitized). Takes that finish through this state
    /// machine are appended automatically by [`Self::apply`]; use
    /// this for takes placed by the integrator outside the panel.
    pub fn add_take(&mut self, take: RecordedTake) {
        self.takes.push(RecordedTake {
            device: take.device.and_then(|name| {
                let trimmed = name.trim().to_string();
                if trimmed.is_empty() {
                    None
                } else {
                    Some(trimmed)
                }
            }),
            duration_sec: sanitize_seconds(take.duration_sec),
            ..take
        });
    }

    /// The most recently recorded take, if any.
    pub fn latest_take(&self) -> Option<&RecordedTake> {
        self.takes.last()
    }

    /// Advance the countdown/recording clock by `dt_sec` and refresh
    /// the meter level from `sampler` (see [`mic_level_for_state`]).
    /// Outside the meter-live phases this only forces the level to
    /// `0.0`. The panel renderer calls this internally each frame;
    /// headless drivers call it directly.
    pub fn tick(&mut self, dt_sec: f64, sampler: &dyn Fn(f64) -> f32) {
        self.apply(VoiceoverEvent::Tick { dt_sec });
        self.mic_level = mic_level_for_state(&self.state, sampler);
    }

    /// Poll this frame's playhead for a punch crossing, delegating to
    /// [`PunchCrossingTracker::observe`] on
    /// [`Self::punch_crossing_tracker`] (see that method for the exact
    /// semantics, including non-finite samples being ignored).
    ///
    /// This only observes: it does not update [`Self::playhead_sec`]
    /// (the integrator owns that field) and it never changes the
    /// lifecycle state. Integrator transport wiring: install the
    /// take's plan with
    /// `panel.punch_crossing_tracker.set_plan(Some(plan))` when the
    /// take starts, call this once per frame with the transport
    /// playhead while recording, and when the result is
    /// [`PunchCrossing::ReachedPunchOut`] ([`is_auto_stop`]) stop the
    /// capture backend and dispatch the existing panel stop path --
    /// [`Self::stop`] (legacy) or [`Self::begin_saving`] (two-step) --
    /// with the backend's written file. Skipping frames is safe for
    /// edge detection (a jump over the whole punch still reports
    /// `ReachedPunchOut`), but the playhead passed must be the real
    /// transport position after any seek.
    pub fn observe_playhead(&mut self, playhead_sec: f64) -> Option<PunchCrossing> {
        self.punch_crossing_tracker.observe(playhead_sec)
    }

    pub fn is_idle(&self) -> bool {
        self.state.is_idle()
    }

    pub fn is_monitoring(&self) -> bool {
        self.state.is_monitoring()
    }

    pub fn is_countdown(&self) -> bool {
        self.state.is_countdown()
    }

    pub fn is_recording(&self) -> bool {
        self.state.is_recording()
    }

    pub fn is_saving(&self) -> bool {
        self.state.is_saving()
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
/// Per frame this advances the countdown/recording clocks (egui
/// predicted dt), re-samples the meter through `mic_level_sampler`
/// (called while meter-live: monitoring/countdown/recording), shows
/// the device in a picker when [`VoiceoverPanelState::devices`]
/// is non-empty (System default `None` plus the enumerated devices,
/// see [`device_options`]; populated by an integrator calling
/// [`VoiceoverPanelState::refresh_devices`]) and otherwise in the
/// free-text field, the countdown slider, and Record / Stop / Cancel /
/// Reset buttons plus a Check level toggle, enabled per phase. Esc
/// cancels a countdown/recording (web parity). Button clicks are
/// applied through the pure [`transition`] reducer immediately.
///
/// Stop uses [`VoiceoverPanelState::output_path`] as the take file; if
/// it is unset the click dispatches `Fail` with
/// [`CAPTURE_NOT_WIRED_ERROR`] -- no capture backend exists yet (TODO:
/// cpal/WASAPI, see the module docs), and this panel does not fake a
/// saved recording. A real backend integration should stop the stream
/// itself and dispatch `BeginSaving`/`Saved` (or legacy `Stop`) via
/// [`VoiceoverPanelState::begin_saving`] / [`VoiceoverPanelState::apply`].
pub fn render_voiceover_panel(
    ui: &mut Ui,
    state: &mut VoiceoverPanelState,
    mic_level_sampler: &dyn Fn(f64) -> f32,
) {
    state.sanitize();

    // Advance the clocks + meter for this frame (no-ops unless the
    // state is countdown/recording or meter-live, apart from forcing
    // the level to 0).
    let dt_sec = ui.ctx().input(|input| input.predicted_dt) as f64;
    state.tick(dt_sec, mic_level_sampler);

    let monitoring = state.is_monitoring();
    let countdown = state.is_countdown();
    let recording = state.is_recording();
    let saving = state.is_saving();
    let recorded = state.is_recorded();
    let errored = state.is_error();
    // Busy phases lock the device/countdown/preference controls
    // (web `busy = countdown | recording | saving`).
    let busy = countdown || recording || saving;
    // Esc cancels a countdown/recording (web key handler); checked
    // before widgets so it works regardless of focus in the panel.
    let esc_cancel = (countdown || recording)
        && ui.ctx().input(|input| input.key_pressed(egui::Key::Escape));

    ui.heading("Voiceover");
    ui.separator();

    // Device name (not editable while busy: the backend would be using it).
    // With enumerated devices this is a picker; without any it stays
    // the free-text field (device count shown either way).
    if state.devices.is_empty() {
        ui.horizontal(|ui| {
            ui.label("Microphone:").on_hover_text(
                "Input device name (free text until a backend enumerates devices)",
            );
            ui.add_enabled(
                !busy,
                TextEdit::singleline(&mut state.device_name).desired_width(180.0),
            );
            ui.label(format!("{} device(s)", state.devices.len()));
        });
    } else {
        // Collect the pick in a local `Option<String>` draft while
        // the combo iterates the options, then apply it via
        // `set_device_name_option` (which also mirrors into prefs)
        // once that borrow is over -- the T2303 settings-picker
        // pattern: a no-input frame leaves the stored selection
        // untouched, including a remembered device enumeration does
        // not currently offer. While busy the choice is locked,
        // shown as a plain label instead.
        let device_count = state.devices.len();
        let current = state.take_device();
        let options = device_options(current.as_deref(), &state.devices);
        let mut draft = current.clone();
        let previous = current;
        let selected_text = options
            .iter()
            .find(|(_, value)| value == &draft)
            .map(|(label, _)| label.clone())
            .unwrap_or_else(|| match &draft {
                Some(name) => name.clone(),
                None => "System default".to_string(),
            });
        ui.horizontal(|ui| {
            if busy {
                ui.label(format!("Microphone: {selected_text}"));
            } else {
                egui::ComboBox::from_label("Microphone:")
                    .selected_text(selected_text)
                    .show_ui(ui, |ui| {
                        for (label, value) in &options {
                            ui.selectable_value(&mut draft, value.clone(), label.clone());
                        }
                    });
            }
            ui.label(format!("{device_count} device(s)"));
        });
        if draft != previous {
            state.set_device_name_option(draft.as_deref());
        }
    }
    if let Some(error) = &state.devices_error {
        ui.colored_label(Color32::RED, error.to_string());
    }

    // Meter (sampler already applied by tick above) + Check level toggle.
    let level = sanitize_mic_level(state.mic_level);
    let mut monitor_clicked = false;
    ui.horizontal(|ui| {
        ui.label("Mic level");
        // egui 0.29.1 `ProgressBar::new` defaults to `text: None` (no
        // in-bar percentage); its 0-arg `show_percentage()` would
        // *enable* an in-bar "NN%", so it is deliberately not called.
        // The adjacent label below already shows the level percent.
        ui.add(ProgressBar::new(level).desired_width(180.0));
        ui.label(format!("{:.0}%", level * 100.0));
        monitor_clicked = ui
            .add_enabled(
                state.is_idle() || monitoring,
                Button::new(if monitoring {
                    "Stop check"
                } else {
                    "Check level"
                }),
            )
            .clicked();
    });

    // Countdown/pre-roll slider (0..=5 s). The value label shows the
    // length only when > 0 ("None" at 0, web select wording); the
    // slider itself always stays visible so 0 can be raised again.
    ui.horizontal(|ui| {
        ui.label("Countdown:");
        ui.add_enabled(
            !busy,
            Slider::new(&mut state.prefs.countdown_sec, 0.0..=MAX_PRE_ROLL_SECONDS),
        );
        let countdown_sec = state.prefs.effective_countdown_sec();
        if countdown_sec >= 1.0 {
            ui.label(format!("{countdown_sec:.0} s countdown"));
        } else if countdown_sec > 0.0 {
            ui.label(format!("{countdown_sec:.1} s countdown"));
        } else {
            ui.label("None");
        }
    });

    ui.add_enabled(
        !busy,
        Checkbox::new(
            &mut state.prefs.muted_while_recording,
            "Mute playback while recording",
        ),
    );

    // Status line per state.
    match &state.state {
        VoiceoverState::Idle => {
            ui.label("No recording yet");
        }
        VoiceoverState::Monitoring => {
            ui.label("Checking microphone level");
        }
        VoiceoverState::Countdown {
            remaining_sec, ..
        } => {
            let remaining = countdown_remaining_sec(*remaining_sec);
            if remaining > 0 {
                ui.label(format!("Get ready: {remaining}"));
            } else {
                ui.label("Get ready");
            }
        }
        VoiceoverState::Recording { elapsed_sec } => {
            ui.label(format!("Recording {}", format_duration(*elapsed_sec)));
        }
        VoiceoverState::Saving { .. } => {
            ui.label("Saving recording...");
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
            .add_enabled(!busy, Button::new("Record"))
            .clicked();
        stop_clicked = ui.add_enabled(recording, Button::new("Stop")).clicked();
        if saving {
            ui.add_enabled(false, Button::new("Saving..."));
        }
        cancel_clicked = ui
            .add_enabled(recording || countdown || monitoring || errored, Button::new("Cancel"))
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
    } else if cancel_clicked || esc_cancel {
        state.cancel();
    } else if monitor_clicked {
        if monitoring {
            state.stop_monitor();
        } else {
            state.start_monitor();
        }
    } else if record_clicked {
        // Panel Record honors the countdown pref (count-in when > 0).
        state.start_take();
    } else if reset_clicked {
        state.reset();
    }

    // Takes finished this session (labels only; click-to-seek/select
    // arrives with the placement wave).
    if !state.takes.is_empty() {
        ui.separator();
        ui.label(format!("Takes: {}", state.takes.len()));
        for take in &state.takes {
            ui.label(format!(
                "{} ({})",
                take.path,
                format_duration(take.duration_sec)
            ));
        }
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
        assert!(panel.devices.is_empty(), "no devices enumerated yet");
        assert_eq!(panel.devices_error, None);
        assert!(panel.device_names().is_empty());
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
    fn recording_elapsed_label_matches_format_timecode() {
        // Exact delegate behavior (`crate::preview::format_timecode`):
        // `mm:ss.s`, negative/non-finite sanitizing to `"00:00.0"`.
        for (elapsed_sec, expected) in [
            (0.0, "00:00.0"),
            (65.5, "01:05.5"),
            (600.0, "10:00.0"),
            (-2.0, "00:00.0"),
            (f64::NAN, "00:00.0"),
            (f64::INFINITY, "00:00.0"),
            (f64::NEG_INFINITY, "00:00.0"),
        ] {
            assert_eq!(
                recording_elapsed_label(elapsed_sec),
                expected,
                "elapsed {elapsed_sec}"
            );
        }
    }

    #[test]
    fn recording_elapsed_sec_from_instant_is_small_and_nonnegative() {
        let elapsed = recording_elapsed_sec(std::time::Instant::now());
        assert!(
            (0.0..1.0).contains(&elapsed),
            "just-started instant should be < 1s in, got {elapsed}"
        );
    }

    #[test]
    fn render_panel_smoke_idle_and_recording() {
        use egui::{Context, RawInput};

        let ctx = Context::default();
        let mut panel = VoiceoverPanelState::new("Test Mic");
        let _ = ctx.run(RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_voiceover_panel(ui, &mut panel, &|elapsed| fake_mic_level(elapsed));
            });
        });
        assert_eq!(panel.state, VoiceoverState::Idle);
        assert_eq!(panel.mic_level, 0.0);

        // While recording the render tick samples the fake meter.
        panel.record();
        let _ = ctx.run(RawInput::default(), |ctx| {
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

    // --- T657: extended phases (Monitoring/Countdown/Saving) ---------------

    fn countdown(remaining_sec: f64) -> VoiceoverState {
        VoiceoverState::Countdown {
            remaining_sec,
            plan: PunchPlan::default(),
        }
    }

    fn saving(path: &str, duration_sec: f64) -> VoiceoverState {
        VoiceoverState::Saving {
            path: PathBuf::from(path),
            duration_sec,
        }
    }

    #[test]
    fn new_flow_monitor_countdown_recording_saving_recorded() {
        // Idle -> Monitoring -> Countdown -> Recording -> Saving -> Recorded.
        let state = transition(
            VoiceoverState::Idle,
            VoiceoverEvent::StartMonitor,
        );
        assert_eq!(state, VoiceoverState::Monitoring);
        assert!(state.is_monitoring() && state.is_meter_live());

        let plan = PunchPlan {
            record_from_sec: 4.0,
            stop_at_sec: Some(9.0),
        };
        let state = transition(
            state,
            VoiceoverEvent::BeginCountdown {
                remaining_sec: 2.0,
                plan: plan.clone(),
            },
        );
        assert_eq!(
            state,
            VoiceoverState::Countdown {
                remaining_sec: 2.0,
                plan: plan.clone(),
            }
        );
        // Tick counts down, then flips to Recording at <= 0.
        let state = transition(state, VoiceoverEvent::Tick { dt_sec: 1.25 });
        assert_eq!(
            state,
            VoiceoverState::Countdown {
                remaining_sec: 0.75,
                plan: plan.clone(),
            }
        );
        assert_eq!(state.remaining_countdown_sec(), Some(0.75));
        let state = transition(state, VoiceoverEvent::Tick { dt_sec: 1.0 });
        assert_eq!(state, recording(0.0));

        let state = transition(state, VoiceoverEvent::Tick { dt_sec: 2.5 });
        assert_eq!(state, recording(2.5));
        // Two-step save: invalid duration falls back to elapsed (Stop parity).
        let state = transition(
            state,
            VoiceoverEvent::BeginSaving {
                path: PathBuf::from("take.wav"),
                duration_sec: 0.0,
            },
        );
        assert_eq!(state, saving("take.wav", 2.5));
        assert!(state.is_saving() && !state.is_meter_live());
        let state = transition(state, VoiceoverEvent::Saved);
        assert_eq!(state, recorded("take.wav", 2.5));
        assert!(state.is_recorded());
    }

    #[test]
    fn countdown_zero_or_invalid_goes_straight_to_recording() {
        for remaining_sec in [0.0, -3.0, f64::NAN, f64::INFINITY] {
            assert_eq!(
                transition(
                    VoiceoverState::Idle,
                    VoiceoverEvent::BeginCountdown {
                        remaining_sec,
                        plan: PunchPlan::default(),
                    }
                ),
                recording(0.0),
                "remaining {remaining_sec} starts immediately"
            );
        }
        // Re-record with count-in from Recorded/Error also works.
        for from in [recorded("old.wav", 1.0), error("boom")] {
            assert_eq!(
                transition(
                    from,
                    VoiceoverEvent::BeginCountdown {
                        remaining_sec: 3.0,
                        plan: PunchPlan::default(),
                    }
                ),
                countdown(3.0)
            );
        }
    }

    #[test]
    fn illegal_transitions_in_new_phases_are_ignored() {
        // Saved only from Saving.
        for from in [
            VoiceoverState::Idle,
            VoiceoverState::Monitoring,
            countdown(1.0),
            recording(1.0),
            recorded("t.wav", 1.0),
            error("boom"),
        ] {
            assert_eq!(
                transition(from.clone(), VoiceoverEvent::Saved),
                from,
                "Saved from {from:?}"
            );
        }
        // BeginSaving only from Recording (the stop-and-save entry;
        // legal case asserted below and in
        // `new_flow_monitor_countdown_recording_saving_recorded`).
        for from in [
            VoiceoverState::Idle,
            VoiceoverState::Monitoring,
            countdown(1.0),
            saving("t.wav", 1.0),
            recorded("t.wav", 1.0),
            error("boom"),
        ] {
            assert_eq!(
                transition(
                    from.clone(),
                    VoiceoverEvent::BeginSaving {
                        path: PathBuf::from("t.wav"),
                        duration_sec: 1.0,
                    }
                ),
                from,
                "BeginSaving from {from:?}"
            );
        }
        assert_eq!(
            transition(
                recording(1.0),
                VoiceoverEvent::BeginSaving {
                    path: PathBuf::from("t.wav"),
                    duration_sec: 1.0,
                }
            ),
            saving("t.wav", 1.0),
            "BeginSaving from Recording enters Saving"
        );
        // Monitor toggles only Idle <-> Monitoring (closing a monitor
        // must never kill a recording).
        for from in [recording(1.0), countdown(1.0), saving("t.wav", 1.0)] {
            assert_eq!(
                transition(from.clone(), VoiceoverEvent::StartMonitor),
                from
            );
            assert_eq!(
                transition(from.clone(), VoiceoverEvent::StopMonitor),
                from
            );
        }
        assert_eq!(
            transition(
                VoiceoverState::Monitoring,
                VoiceoverEvent::StartMonitor
            ),
            VoiceoverState::Monitoring,
            "double StartMonitor is a no-op"
        );
        // Record/BeginCountdown never interrupt a busy phase.
        for from in [recording(2.0), countdown(2.0), saving("t.wav", 2.0)] {
            assert_eq!(
                transition(from.clone(), VoiceoverEvent::Record),
                from,
                "Record from {from:?}"
            );
            assert_eq!(
                transition(
                    from.clone(),
                    VoiceoverEvent::BeginCountdown {
                        remaining_sec: 1.0,
                        plan: PunchPlan::default(),
                    }
                ),
                from,
                "BeginCountdown from {from:?}"
            );
        }
        // Reset still reaches Idle from every new phase.
        for from in [
            VoiceoverState::Monitoring,
            countdown(1.0),
            saving("t.wav", 1.0),
        ] {
            assert_eq!(transition(from, VoiceoverEvent::Reset), VoiceoverState::Idle);
        }
    }

    #[test]
    fn cancel_stop_and_fail_from_new_phases() {
        // Cancel/Esc path: Monitoring/Countdown -> Idle.
        assert_eq!(
            transition(VoiceoverState::Monitoring, VoiceoverEvent::Cancel),
            VoiceoverState::Idle
        );
        assert_eq!(
            transition(countdown(2.0), VoiceoverEvent::Cancel),
            VoiceoverState::Idle
        );
        // Web parity: Stop during countdown is a cancel.
        assert_eq!(
            transition(
                countdown(2.0),
                VoiceoverEvent::Stop {
                    path: PathBuf::from("t.wav"),
                    duration_sec: 1.0,
                }
            ),
            VoiceoverState::Idle
        );
        // A save in flight is not cancellable (it finishes or fails).
        assert_eq!(
            transition(saving("t.wav", 1.0), VoiceoverEvent::Cancel),
            saving("t.wav", 1.0)
        );
        // Fail reaches Error from every capture phase...
        for from in [
            VoiceoverState::Monitoring,
            countdown(1.0),
            saving("t.wav", 1.0),
        ] {
            assert_eq!(
                transition(
                    from.clone(),
                    VoiceoverEvent::Fail {
                        message: "device unplugged".to_string()
                    }
                ),
                error("device unplugged"),
                "Fail from {from:?}"
            );
        }
        // ...but a finished take still survives (existing rule kept).
        assert_eq!(
            transition(
                recorded("t.wav", 1.0),
                VoiceoverEvent::FailWith {
                    error: VoiceoverError::NoDevice,
                }
            ),
            recorded("t.wav", 1.0)
        );
        assert_eq!(
            transition(
                countdown(1.0),
                VoiceoverEvent::FailWith {
                    error: VoiceoverError::PermissionDenied,
                }
            ),
            error(&VoiceoverError::PermissionDenied.to_string())
        );
    }

    #[test]
    fn countdown_state_sanitizes_dirty_values() {
        let dirty = VoiceoverState::Countdown {
            remaining_sec: f64::NAN,
            plan: PunchPlan {
                record_from_sec: -5.0,
                stop_at_sec: Some(f64::NAN),
            },
        };
        assert_eq!(
            dirty.sanitized(),
            VoiceoverState::Countdown {
                remaining_sec: 0.0,
                plan: PunchPlan {
                    record_from_sec: 0.0,
                    stop_at_sec: None,
                },
            }
        );
        // Sanitized-out countdown flips to Recording on the next tick.
        assert_eq!(
            transition(dirty, VoiceoverEvent::Tick { dt_sec: 0.1 }),
            recording(0.0)
        );
    }

    #[test]
    fn mic_level_samples_in_monitoring_and_countdown_not_saving() {
        let calls = Cell::new(0u32);
        let sampler = |elapsed: f64| {
            calls.set(calls.get() + 1);
            assert_eq!(elapsed, 0.0, "monitor/countdown sample at 0 elapsed");
            0.5
        };
        assert_eq!(
            mic_level_for_state(&VoiceoverState::Monitoring, &sampler),
            0.5
        );
        assert_eq!(mic_level_for_state(&countdown(2.0), &sampler), 0.5);
        assert_eq!(calls.get(), 2);
        assert_eq!(mic_level_for_state(&saving("t.wav", 1.0), &sampler), 0.0);
        assert_eq!(calls.get(), 2, "sampler not called while Saving");
    }

    // --- T657: prefs sanitize / latency / punch / countdown helpers ------

    #[test]
    fn prefs_defaults_and_sanitize_clamps() {
        let prefs = VoiceoverPrefs::default();
        assert_eq!(prefs.device_name, None);
        assert_eq!(prefs.countdown_sec, 3.0, "web default pre-roll");
        assert_eq!(prefs.target_track, None);
        assert!(prefs.muted_while_recording);

        // NaN/inf -> 0 (native spec), negatives -> 0, > 5 -> 5.
        for (raw, expected) in [
            (f32::NAN, 0.0),
            (f32::INFINITY, 0.0),
            (f32::NEG_INFINITY, 0.0),
            (-1.5, 0.0),
            (0.0, 0.0),
            (2.5, 2.5),
            (5.0, 5.0),
            (99.0, 5.0),
        ] {
            let dirty = VoiceoverPrefs {
                countdown_sec: raw,
                ..VoiceoverPrefs::default()
            };
            assert_eq!(dirty.sanitized().countdown_sec, expected, "raw {raw}");
            assert_eq!(dirty.effective_countdown_sec(), expected, "raw {raw}");
        }
        // Device trimmed; blank -> None (system default).
        let dirty = VoiceoverPrefs {
            device_name: Some("  USB Mic  ".to_string()),
            ..VoiceoverPrefs::default()
        };
        assert_eq!(dirty.sanitized().device_name.as_deref(), Some("USB Mic"));
        for blank in ["", "   "] {
            let dirty = VoiceoverPrefs {
                device_name: Some(blank.to_string()),
                ..VoiceoverPrefs::default()
            };
            assert_eq!(dirty.sanitized().device_name, None, "blank {blank:?}");
        }
        // In-place sanitize() matches sanitized().
        let mut dirty = VoiceoverPrefs {
            countdown_sec: f32::NAN,
            device_name: Some("  ".to_string()),
            target_track: Some(2),
            muted_while_recording: false,
        };
        dirty.sanitize();
        assert_eq!(dirty.countdown_sec, 0.0);
        assert_eq!(dirty.device_name, None);
        assert_eq!(dirty.target_track, Some(2), "valid fields untouched");
        assert!(!dirty.muted_while_recording);
    }

    #[test]
    fn latency_compensation_capped_at_quarter_second() {
        // Web takeTimelineStart goldens (voiceover-logic.test.ts:76-83).
        assert_eq!(compensate_latency_sec(None), 0.0);
        assert_eq!(compensate_latency_sec(Some(f64::NAN)), 0.0);
        assert_eq!(compensate_latency_sec(Some(-1.0)), 0.0);
        assert_eq!(compensate_latency_sec(Some(0.04)), 0.04);
        assert_eq!(compensate_latency_sec(Some(5.0)), 0.25, "cap");
        assert!(
            (take_timeline_start(10.0, Some(0.04)) - 9.96).abs() < 1e-9,
            "web golden is toBeCloseTo(9.96)"
        );
        assert_eq!(take_timeline_start(10.0, Some(5.0)), 9.75);
        assert_eq!(take_timeline_start(0.01, Some(0.1)), 0.0);
        assert_eq!(take_timeline_start(10.0, None), 10.0);
        assert_eq!(take_timeline_start(10.0, Some(f64::NAN)), 10.0);
        assert_eq!(take_timeline_start(10.0, Some(-1.0)), 10.0);
        assert_eq!(take_timeline_start(f64::NAN, Some(0.1)), 0.0);
    }

    #[test]
    fn punch_plan_clamps_and_falls_back() {
        // Valid punch wins over the playhead.
        assert_eq!(
            punch_plan(10.0, Some(2.0), Some(5.0), 60.0),
            PunchPlan {
                record_from_sec: 2.0,
                stop_at_sec: Some(5.0),
            }
        );
        // No marks / one mark only -> playhead until stopped.
        for (pin, pout) in [(None, None), (Some(2.0), None), (None, Some(5.0))] {
            assert_eq!(
                punch_plan(10.0, pin, pout, 60.0),
                PunchPlan {
                    record_from_sec: 10.0,
                    stop_at_sec: None,
                },
                "marks {pin:?}/{pout:?}"
            );
        }
        // In > Out and too-short ranges fall back to the playhead.
        assert_eq!(
            punch_plan(10.0, Some(5.0), Some(2.0), 60.0).stop_at_sec,
            None
        );
        assert_eq!(
            punch_plan(10.0, Some(2.0), Some(2.01), 60.0).stop_at_sec,
            None,
            "range < MIN_PUNCH_SECONDS"
        );
        assert_eq!(
            punch_plan(10.0, Some(2.0), Some(2.04), 60.0).stop_at_sec,
            None,
            "MIN_PUNCH_SECONDS - 0.01 rejected (epsilon must not widen the gate)"
        );
        assert_eq!(
            punch_plan(10.0, Some(2.0), Some(2.05), 60.0).stop_at_sec,
            Some(2.05),
            "exactly MIN_PUNCH_SECONDS counts (2.05 - 2.0 < 0.05 in f64)"
        );
        // Negatives clamp to 0 (playhead and punch start).
        assert_eq!(punch_plan(-3.0, None, None, 60.0).record_from_sec, 0.0);
        assert_eq!(
            punch_plan(10.0, Some(-1.0), Some(2.0), 60.0),
            PunchPlan {
                record_from_sec: 0.0,
                stop_at_sec: Some(2.0),
            }
        );
        // Beyond the timeline duration clamps to the end.
        assert_eq!(
            punch_plan(999.0, None, None, 60.0).record_from_sec,
            60.0
        );
        assert_eq!(
            punch_plan(10.0, Some(58.0), Some(999.0), 60.0),
            PunchPlan {
                record_from_sec: 58.0,
                stop_at_sec: Some(60.0),
            }
        );
        // Punch entirely beyond the end collapses -> playhead fallback.
        assert_eq!(
            punch_plan(10.0, Some(70.0), Some(80.0), 60.0),
            PunchPlan {
                record_from_sec: 10.0,
                stop_at_sec: None,
            }
        );
        // Non-finite marks fall back; unknown duration (0) is unbounded.
        assert_eq!(
            punch_plan(10.0, Some(f64::NAN), Some(5.0), 60.0).stop_at_sec,
            None
        );
        assert_eq!(
            punch_plan(10.0, Some(58.0), Some(999.0), 0.0).stop_at_sec,
            Some(999.0)
        );
        assert_eq!(
            punch_plan(f64::NAN, None, None, f64::NAN).record_from_sec,
            0.0
        );
        // Web punchRange goldens (marks-only helper; the public
        // playhead-gated `punch_range` is T1671, tested below).
        assert_eq!(punch_marks_range(2.0, 5.0), Some((2.0, 5.0)));
        assert_eq!(punch_marks_range(5.0, 4.0), None);
        assert_eq!(punch_marks_range(2.0, 2.01), None);
        assert_eq!(punch_marks_range(2.0, 2.04), None, "MIN_PUNCH_SECONDS - 0.01");
        assert_eq!(
            punch_marks_range(2.0, 2.05),
            Some((2.0, 2.05)),
            "exactly MIN_PUNCH_SECONDS counts despite f64 representation"
        );
        assert_eq!(punch_marks_range(f64::NAN, 5.0), None);
    }

    // --- T1671: punch-in gate (punch_range / PunchSettings / panel) -----

    /// One `(playhead, punch_in, punch_out, expected)` row of the
    /// half-open punch-range table below.
    type PunchRangeCase = (f64, Option<f64>, Option<f64>, Option<PunchRange>);

    #[test]
    fn punch_range_table_half_open_finite_and_clamped() {
        // (playhead, punch_in, punch_out, expected)
        let cases: [PunchRangeCase; 21] = [
            (3.0, Some(2.0), Some(5.0), Some((2.0, 5.0))), // inside
            (2.0, Some(2.0), Some(5.0), Some((2.0, 5.0))), // at In: inside
            (4.999, Some(2.0), Some(5.0), Some((2.0, 5.0))), // just before Out
            (5.0, Some(2.0), Some(5.0), None), // at Out: outside (auto-stop)
            (5.001, Some(2.0), Some(5.0), None), // past Out
            (1.999, Some(2.0), Some(5.0), None), // before In
            (0.0, Some(0.0), Some(5.0), Some((0.0, 5.0))), // at 0 / In = 0
            (-1.0, Some(0.0), Some(5.0), Some((0.0, 5.0))), // negative playhead clamps to 0
            (0.5, Some(-2.0), Some(5.0), Some((0.0, 5.0))), // negative In clamps to 0
            (3.0, Some(5.0), Some(2.0), None), // inverted
            (3.0, Some(3.0), Some(3.0), None), // equal: Out > In required
            (0.0, Some(-1.0), Some(0.0), None), // Out <= clamped In (0)
            (3.0, None, Some(5.0), None), // missing In
            (3.0, Some(2.0), None, None), // missing Out
            (3.0, None, None, None), // missing both
            (f64::NAN, Some(2.0), Some(5.0), None), // NaN playhead
            (3.0, Some(f64::NAN), Some(5.0), None), // NaN In
            (3.0, Some(2.0), Some(f64::NAN), None), // NaN Out
            (3.0, Some(2.0), Some(f64::INFINITY), None), // infinite Out
            (f64::INFINITY, Some(2.0), Some(5.0), None), // infinite playhead
            (2.005, Some(2.0), Some(2.01), Some((2.0, 2.01))), // tiny range: no web minimum here
        ];
        for (playhead, punch_in, punch_out, expected) in cases {
            assert_eq!(
                punch_range(playhead, punch_in, punch_out),
                expected,
                "playhead {playhead}, in {punch_in:?}, out {punch_out:?}"
            );
        }
    }

    #[test]
    fn punch_settings_sanitize_and_panel_gating() {
        // Default is disabled on the struct and on a fresh panel.
        assert_eq!(
            PunchSettings::default(),
            PunchSettings {
                enabled: false,
                in_sec: 0.0,
                out_sec: 0.0
            }
        );
        let mut panel = VoiceoverPanelState::default();
        assert_eq!(panel.punch, PunchSettings::default());
        // Disabled: record anywhere (even a garbage playhead), never
        // auto-stops -- the T1671 gate is opt-in only.
        for playhead in [0.0, 99.0, f64::NAN] {
            assert!(should_record_at(&panel, playhead), "disabled at {playhead}");
            assert!(!punch_auto_stop_at(&panel, playhead), "disabled at {playhead}");
        }

        // Sanitize: finite marks kept, negative/non-finite -> 0,
        // enabled carried verbatim; in-place matches the copy fn.
        let dirty = PunchSettings {
            enabled: true,
            in_sec: -3.0,
            out_sec: f64::INFINITY,
        };
        assert_eq!(
            dirty.sanitized(),
            PunchSettings {
                enabled: true,
                in_sec: 0.0,
                out_sec: 0.0
            }
        );
        let mut cleaned = dirty;
        cleaned.sanitize();
        assert_eq!(cleaned, dirty.sanitized());
        assert_eq!(PunchSettings::new(true, 2.0, 5.0).range(), Some((2.0, 5.0)));
        assert_eq!(PunchSettings::new(true, 5.0, 2.0).range(), None);
        assert_eq!(PunchSettings::new(true, 3.0, 3.0).range(), None);
        assert_eq!(
            PunchSettings::new(false, 2.0, 5.0).range(),
            Some((2.0, 5.0)),
            "range() reports marks regardless of enabled"
        );

        // Enabled panel over [2, 5): should_record_at is the
        // half-open inside check; auto-stop fires at/after Out.
        panel.punch = PunchSettings::new(true, 2.0, 5.0);
        for (playhead, record, stop) in [
            (0.0, false, false),
            (1.999, false, false),
            (2.0, true, false),
            (3.5, true, false),
            (4.999, true, false),
            (5.0, false, true),
            (99.0, false, true),
            (f64::NAN, false, false),
            (f64::INFINITY, false, false),
        ] {
            assert_eq!(
                should_record_at(&panel, playhead),
                record,
                "should_record_at at {playhead}"
            );
            assert_eq!(
                punch_auto_stop_at(&panel, playhead),
                stop,
                "punch_auto_stop_at at {playhead}"
            );
            // The settings methods agree with the free fns.
            assert_eq!(panel.punch.should_record_at(playhead), record);
            assert_eq!(panel.punch.punch_auto_stop_at(playhead), stop);
        }

        // Enabled but invalid range (Out <= In): never inside, and
        // no spurious auto-stop at/after the (invalid) Out mark.
        panel.punch = PunchSettings::new(true, 5.0, 2.0);
        for playhead in [0.0, 3.0, 99.0] {
            assert!(!should_record_at(&panel, playhead), "invalid at {playhead}");
            assert!(!punch_auto_stop_at(&panel, playhead), "invalid at {playhead}");
        }

        // Panel sanitize() cleans a directly-edited dirty punch.
        panel.punch = PunchSettings {
            enabled: true,
            in_sec: f64::NAN,
            out_sec: -1.0,
        };
        panel.sanitize();
        assert_eq!(
            panel.punch,
            PunchSettings {
                enabled: true,
                in_sec: 0.0,
                out_sec: 0.0
            }
        );
    }

    // --- Take placement (placement_for_take / _with_settings) ----------

    /// One `(take, punch, playhead, timeline, expected)` row of
    /// the take-placement table below.
    type PlacementCase = (f64, Option<PunchRange>, f64, f64, Option<TakePlacement>);

    #[test]
    fn placement_for_take_table_punch_playhead_and_unbounded() {
        let placed = |start_sec: f64, duration_sec: f64| {
            Some(TakePlacement {
                start_sec,
                duration_sec,
                source_in_sec: 0.0,
            })
        };
        // (take, punch, playhead, timeline, expected)
        let cases: [PlacementCase; _] = [
            (10.0, Some((2.0, 5.0)), 0.0, 20.0, placed(2.0, 3.0)), // punch shorter than take
            (2.0, Some((2.0, 5.0)), 0.0, 20.0, placed(2.0, 2.0)), // take shorter than punch
            (10.0, Some((8.0, 12.0)), 0.0, 10.0, placed(8.0, 2.0)), // punch truncated by timeline end
            (10.0, Some((2.0, 10.0)), 99.0, 10.0, placed(2.0, 8.0)), // punch exactly to end; playhead ignored
            (4.0, Some((0.0, 4.0)), 9.0, 20.0, placed(0.0, 4.0)), // punch at 0
            (4.0, Some((2.0, 2.5)), 0.0, 20.0, placed(2.0, 0.5)), // tiny punch: no minimum here
            (4.0, None, 3.0, 20.0, placed(3.0, 4.0)),             // plain playhead
            (10.0, None, 8.0, 10.0, placed(8.0, 2.0)),            // truncated by remaining timeline
            (2.0, None, 8.0, 10.0, placed(8.0, 2.0)),             // exactly fills remaining timeline
            (4.0, None, 20.0, 10.0, None),                        // playhead beyond end
            (4.0, None, 10.0, 10.0, None),                        // playhead at end: start >= duration
            (4.0, Some((15.0, 18.0)), 0.0, 10.0, None),           // punch start beyond end
            (4.0, Some((10.0, 12.0)), 0.0, 10.0, None),           // punch start at end
            (4.0, None, 3.0, 0.0, placed(3.0, 4.0)),              // unbounded: zero timeline
            (4.0, None, 3.0, -5.0, placed(3.0, 4.0)),             // unbounded: negative timeline
            (4.0, None, 3.0, f64::NAN, placed(3.0, 4.0)),         // unbounded: NaN timeline
            (4.0, None, 3.0, f64::INFINITY, placed(3.0, 4.0)),    // unbounded: infinite timeline
            (10.0, Some((2.0, 9.0)), 0.0, f64::NAN, placed(2.0, 7.0)), // punched + unbounded: punch caps
            (4.0, None, -3.0, 20.0, placed(0.0, 4.0)),            // negative playhead clamps to 0
            (10.0, Some((-2.0, 5.0)), 99.0, 20.0, placed(0.0, 5.0)), // negative punch-In clamps to 0
            (10.0, Some((2.0, 5.0)), f64::NAN, 20.0, placed(2.0, 3.0)), // punched: playhead not consulted
            (0.0, None, 3.0, 20.0, None),                         // empty take
            (-2.0, None, 3.0, 20.0, None),                        // negative take
            (f64::NAN, None, 3.0, 20.0, None),                    // NaN take
            (f64::INFINITY, None, 3.0, 20.0, None),               // infinite take
            (4.0, None, f64::NAN, 20.0, None),                    // NaN playhead, unpunched
            (4.0, None, f64::INFINITY, 20.0, None),               // infinite playhead, unpunched
            (4.0, None, f64::NEG_INFINITY, 20.0, None),           // -infinite playhead, unpunched
            (4.0, Some((f64::NAN, 5.0)), 3.0, 20.0, None),        // NaN punch-In
            (4.0, Some((2.0, f64::NAN)), 3.0, 20.0, None),        // NaN punch-Out
            (4.0, Some((2.0, f64::INFINITY)), 3.0, 20.0, None),   // infinite punch-Out
            (4.0, Some((5.0, 2.0)), 3.0, 20.0, None),             // inverted punch
            (4.0, Some((3.0, 3.0)), 3.0, 20.0, None),             // empty punch
            (4.0, Some((-1.0, 0.0)), 3.0, 20.0, None),            // Out <= clamped In (0)
        ];
        for (take, punch, playhead, timeline, expected) in cases {
            assert_eq!(
                placement_for_take(take, punch, playhead, timeline),
                expected,
                "take {take}, punch {punch:?}, playhead {playhead}, timeline {timeline}"
            );
        }
    }

    #[test]
    fn placement_for_take_with_settings_delegates_punch_settings() {
        let placed = |start_sec: f64, duration_sec: f64| {
            Some(TakePlacement {
                start_sec,
                duration_sec,
                source_in_sec: 0.0,
            })
        };
        // Enabled + valid range: punch-In wins over the playhead,
        // and a take shorter than the punch runs its full length.
        assert_eq!(
            placement_for_take_with_settings(
                10.0,
                &PunchSettings::new(true, 2.0, 5.0),
                9.0,
                20.0
            ),
            placed(2.0, 3.0)
        );
        assert_eq!(
            placement_for_take_with_settings(
                2.0,
                &PunchSettings::new(true, 2.0, 5.0),
                9.0,
                20.0
            ),
            placed(2.0, 2.0)
        );
        // Disabled gate: marks are ignored (range() would report
        // them, but placement gates on `enabled`) -- playhead wins.
        assert_eq!(
            placement_for_take_with_settings(
                4.0,
                &PunchSettings::new(false, 2.0, 5.0),
                3.0,
                20.0
            ),
            placed(3.0, 4.0)
        );
        assert_eq!(
            placement_for_take_with_settings(
                4.0,
                &PunchSettings::default(),
                3.0,
                20.0
            ),
            placed(3.0, 4.0)
        );
        // Enabled but invalid range: range() is None, so the
        // delegation falls back to the playhead (documented
        // contrast with a direct malformed Some(..) punch above).
        assert_eq!(
            placement_for_take_with_settings(
                4.0,
                &PunchSettings::new(true, 5.0, 2.0),
                3.0,
                20.0
            ),
            placed(3.0, 4.0)
        );
        // Enabled range goes through T1671 sanitizing range():
        // a NaN In mark sanitizes to 0 before placement.
        assert_eq!(
            placement_for_take_with_settings(
                10.0,
                &PunchSettings {
                    enabled: true,
                    in_sec: f64::NAN,
                    out_sec: 5.0,
                },
                9.0,
                20.0
            ),
            placed(0.0, 5.0)
        );
        // Enabled punch starting at/after a bounded timeline end,
        // and punched placement under an unbounded timeline.
        assert_eq!(
            placement_for_take_with_settings(
                4.0,
                &PunchSettings::new(true, 15.0, 18.0),
                0.0,
                10.0
            ),
            None
        );
        assert_eq!(
            placement_for_take_with_settings(
                10.0,
                &PunchSettings::new(true, 2.0, 5.0),
                0.0,
                f64::NAN
            ),
            placed(2.0, 3.0)
        );
    }

    #[test]
    fn placement_for_take_file_reads_1s_wav_and_places_punch() {
        // Reuses the T1906 synthetic_wav builder (defined with the WAV
        // duration tests below): 48kHz stereo 16-bit, 192_000 data bytes
        // = exactly 1.0 s. The (0.25, 0.75) punch caps that 1 s take to
        // 0.5 s starting at 0.25; the playhead is not consulted.
        let path = std::env::temp_dir().join(format!(
            "openreel-voiceover-t1985-{}.wav",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        std::fs::write(&path, synthetic_wav(48_000, 2, 16, 192_000))
            .expect("write synthetic 1s take");
        let placed = placement_for_take_file(&path, Some((0.25, 0.75)), 99.0, 10.0);
        let placed_settings = placement_for_take_file_with_settings(
            &path,
            &PunchSettings::new(true, 0.25, 0.75),
            99.0,
            10.0,
        );
        let _ = std::fs::remove_file(&path);
        let expected = Some(TakePlacement {
            start_sec: 0.25,
            duration_sec: 0.5,
            source_in_sec: 0.0,
        });
        assert_eq!(placed.expect("1s wav take places"), expected);
        assert_eq!(
            placed_settings.expect("1s wav take places via settings"),
            expected
        );
    }

    #[test]
    fn placement_for_take_file_missing_file_errors_naming_path() {
        let path = std::env::temp_dir().join(format!(
            "openreel-voiceover-t1985-missing-{}.wav",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        // wav_duration_sec's Err propagates unchanged (it names path).
        let error = placement_for_take_file(&path, Some((0.25, 0.75)), 0.0, 10.0)
            .expect_err("missing take cannot open");
        assert!(
            error.contains(&path.display().to_string()),
            "error {error:?} should name {}",
            path.display()
        );
        let settings_error =
            placement_for_take_file_with_settings(&path, &PunchSettings::default(), 0.0, 10.0)
                .expect_err("missing take cannot open via settings variant");
        assert!(
            settings_error.contains(&path.display().to_string()),
            "error {settings_error:?} should name {}",
            path.display()
        );
    }

    // --- T1771: silence trim (bounds / duration / ratio) ---------------

    #[test]
    fn trim_silence_bounds_table_threshold_sanitize_and_nan() {
        // Direct sanitize pins: finite positive kept, everything else 0.
        assert_eq!(sanitize_silence_threshold(0.1), 0.1);
        for bad in [0.0, -0.0, -1.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(sanitize_silence_threshold(bad), 0.0, "threshold {bad}");
        }

        // (samples, threshold, expected inclusive bounds)
        let cases = [
            (vec![], 0.1, None, "empty input"),
            (vec![0.0, 0.0, 0.0], 0.1, None, "all zero"),
            (
                vec![0.01, -0.099, 0.05],
                0.1,
                None,
                "all below threshold (negative by magnitude)",
            ),
            (
                vec![0.0, 0.0, 0.9, 0.0, 0.0],
                0.1,
                Some((2, 2)),
                "single spike",
            ),
            (
                vec![0.0, 0.01, -0.5, 0.2, 0.01, 0.0],
                0.1,
                Some((2, 3)),
                "leading/trailing trim, negative sample counts",
            ),
            (
                vec![0.5, 0.0, -0.5],
                0.1,
                Some((0, 2)),
                "already loud at both edges",
            ),
            (
                vec![0.09, 0.1, -0.1, 0.09],
                0.1,
                Some((1, 2)),
                "exact threshold counts, both signs",
            ),
            (
                vec![0.099, 0.1],
                0.1,
                Some((1, 1)),
                "just below, then exactly at threshold",
            ),
            (
                vec![f32::NAN, 0.0, -0.5, f32::NAN],
                0.1,
                Some((2, 2)),
                "NaN samples are silent and set no bound",
            ),
            (
                vec![f32::NAN, f32::NAN],
                0.1,
                None,
                "all-NaN is all-silent",
            ),
            (
                vec![f32::NAN, 0.0],
                0.0,
                Some((1, 1)),
                "zero threshold: NaN comparison still false -> silent",
            ),
            (
                vec![0.0, -0.01, 0.0],
                -1.0,
                Some((0, 2)),
                "negative threshold sanitizes to 0.0",
            ),
            (
                vec![0.0, 0.0],
                f32::NAN,
                Some((0, 1)),
                "NaN threshold sanitizes to 0.0",
            ),
            (
                vec![0.0, -0.0],
                f32::INFINITY,
                Some((0, 1)),
                "infinite threshold sanitizes to 0.0",
            ),
            (
                vec![0.0, 0.0],
                0.0,
                Some((0, 1)),
                "zero threshold: 0.0 >= 0.0 is non-silent (documented)",
            ),
            (
                vec![0.0, f32::INFINITY, 0.0],
                0.1,
                Some((1, 1)),
                "infinite sample magnitude passes",
            ),
            (
                vec![0.0, f32::NEG_INFINITY, 0.0],
                0.1,
                Some((1, 1)),
                "negative-infinite sample magnitude passes",
            ),
        ];
        for (samples, threshold, expected, label) in cases {
            assert_eq!(
                trim_silence_bounds(&samples, threshold),
                expected,
                "{label}: threshold {threshold}, samples {samples:?}"
            );
        }
    }

    #[test]
    fn trimmed_duration_sec_table_and_bounds_integration() {
        // (samples_len, sample_rate, bounds, expected seconds)
        let cases = [
            (48_000, 48_000, Some((0, 47_999)), 1.0, "one full second"),
            (
                48_000,
                48_000,
                Some((12_000, 35_999)),
                0.5,
                "24000 of 48000 samples",
            ),
            (10, 10, Some((3, 3)), 1.0 / 10.0, "single sample span"),
            (
                48_000,
                48_000,
                Some((0, 0)),
                1.0 / 48_000.0,
                "first sample only",
            ),
            (44_100, 44_100, Some((0, 44_099)), 1.0, "44.1k full second"),
            (10, 48_000, None, 0.0, "None bounds"),
            (10, 0, Some((0, 9)), 0.0, "zero sample rate"),
            (0, 48_000, Some((0, 0)), 0.0, "empty buffer"),
            (10, 10, Some((5, 2)), 0.0, "inverted span"),
            (
                5,
                10,
                Some((0, 9)),
                0.5,
                "last clamped to samples_len - 1",
            ),
            (5, 10, Some((7, 9)), 0.0, "first at/past samples_len"),
        ];
        for (samples_len, sample_rate, bounds, expected, label) in cases {
            assert_eq!(
                trimmed_duration_sec(samples_len, sample_rate, bounds),
                expected,
                "{label}: len {samples_len}, rate {sample_rate}, bounds {bounds:?}"
            );
        }

        // End-to-end: bounds from trim_silence_bounds feed the duration.
        let samples = [0.0, 0.5, 0.0, -0.25, 0.0];
        let bounds = trim_silence_bounds(&samples, 0.1);
        assert_eq!(bounds, Some((1, 3)));
        assert_eq!(trimmed_duration_sec(samples.len(), 3, bounds), 1.0);

        let spike = [0.0, 0.9, 0.0];
        let spike_bounds = trim_silence_bounds(&spike, 0.1);
        assert_eq!(spike_bounds, Some((1, 1)));
        assert_eq!(trimmed_duration_sec(spike.len(), 2, spike_bounds), 0.5);
    }

    #[test]
    fn silence_ratio_table_threshold_sanitize_and_nan() {
        // (samples, threshold, expected silent fraction)
        let cases = [
            (vec![], 0.1, 0.0, "empty input is 0.0 by definition"),
            (
                vec![0.0, 0.01, -0.05],
                0.1,
                1.0,
                "all silent (negative by magnitude)",
            ),
            (
                vec![0.5, -0.5, 0.1],
                0.1,
                0.0,
                "none silent; exact threshold is non-silent",
            ),
            (
                vec![0.0, 0.5, -0.5, 0.01],
                0.1,
                0.5,
                "mixed: negative loud sample is non-silent",
            ),
            (
                vec![f32::NAN, 0.5, f32::NAN, 0.0],
                0.1,
                0.75,
                "NaN samples count as silent (pinned definition)",
            ),
            (vec![f32::NAN, f32::NAN], 0.1, 1.0, "all-NaN is all-silent"),
            (
                vec![0.0, 0.9, 0.0, 0.0, 0.0],
                0.1,
                4.0 / 5.0,
                "single spike: 4 of 5 silent",
            ),
            (
                vec![0.0, -0.01, 0.0],
                -1.0,
                0.0,
                "negative threshold sanitizes to 0.0",
            ),
            (
                vec![0.0, 0.5],
                f32::NAN,
                0.0,
                "NaN threshold sanitizes to 0.0",
            ),
            (
                vec![0.0, -0.0, 0.5],
                0.0,
                0.0,
                "zero threshold: finite samples are non-silent",
            ),
            (
                vec![f32::INFINITY, 0.0],
                0.1,
                0.5,
                "infinite sample is non-silent",
            ),
        ];
        for (samples, threshold, expected, label) in cases {
            assert_eq!(
                silence_ratio(&samples, threshold),
                expected,
                "{label}: threshold {threshold}, samples {samples:?}"
            );
        }

        // Non-power-of-two denominator: 1 of 3 silent.
        let third = silence_ratio(&[0.0, 0.5, -0.5], 0.1);
        assert!((third - 1.0 / 3.0).abs() < 1e-6, "1/3 ratio, got {third}");
    }

    // --- T1837: peak/RMS level in dBFS + meter display clamp -------------

    #[test]
    fn peak_level_dbfs_silence_full_scale_half_and_nan() {
        // Silence and empty input have no finite log: -infinity.
        assert_eq!(peak_level_dbfs(&[]), f32::NEG_INFINITY);
        assert_eq!(peak_level_dbfs(&[0.0, -0.0, 0.0]), f32::NEG_INFINITY);
        assert_eq!(peak_level_dbfs(&[f32::NAN, f32::NAN]), f32::NEG_INFINITY);
        // Full scale (either sign) is exactly 0 dBFS.
        assert_eq!(peak_level_dbfs(&[1.0]), 0.0);
        assert_eq!(peak_level_dbfs(&[0.25, -1.0, 0.5]), 0.0);
        // Half scale: 20 * log10(0.5) ~= -6.02 dB.
        let half = peak_level_dbfs(&[0.1, -0.5, 0.25]);
        assert!((half - -6.0206).abs() < 1e-4, "half scale, got {half}");
        // NaN samples are ignored, not poisonous.
        let mixed = peak_level_dbfs(&[f32::NAN, -0.5, f32::NAN, 0.25]);
        assert!((mixed - -6.0206).abs() < 1e-4, "NaN mixed, got {mixed}");
        // Above full scale is unclamped; infinity stays infinity.
        let hot = peak_level_dbfs(&[2.0]);
        assert!((hot - 6.0206).abs() < 1e-4, "2.0 peak, got {hot}");
        assert_eq!(peak_level_dbfs(&[f32::INFINITY]), f32::INFINITY);
        assert_eq!(peak_level_dbfs(&[f32::NEG_INFINITY]), f32::INFINITY);
    }

    #[test]
    fn rms_level_dbfs_silence_full_scale_constant_and_nan() {
        assert_eq!(rms_level_dbfs(&[]), f32::NEG_INFINITY);
        assert_eq!(rms_level_dbfs(&[0.0, 0.0]), f32::NEG_INFINITY);
        assert_eq!(rms_level_dbfs(&[f32::NAN]), f32::NEG_INFINITY);
        // Full-scale square wave / constant: RMS 1.0 -> 0 dBFS.
        assert_eq!(rms_level_dbfs(&[1.0, -1.0, 1.0, -1.0]), 0.0);
        assert_eq!(rms_level_dbfs(&[-1.0]), 0.0);
        // Constant 0.5 (either sign): RMS 0.5 -> ~-6.02 dBFS.
        let constant = rms_level_dbfs(&[0.5, 0.5, 0.5, 0.5]);
        assert!((constant - -6.0206).abs() < 1e-4, "constant 0.5, got {constant}");
        let signed = rms_level_dbfs(&[0.5, -0.5, 0.5, -0.5]);
        assert!((signed - -6.0206).abs() < 1e-4, "signed 0.5, got {signed}");
        // NaN ignored entirely: excluded from sum AND count, so this
        // averages the two 0.5-magnitude samples only.
        let mixed = rms_level_dbfs(&[0.5, f32::NAN, -0.5, f32::NAN]);
        assert!((mixed - -6.0206).abs() < 1e-4, "NaN mixed, got {mixed}");
        // Infinite sample -> infinite RMS -> +infinity dBFS.
        assert_eq!(rms_level_dbfs(&[0.0, f32::INFINITY]), f32::INFINITY);
    }

    #[test]
    fn level_dbfs_to_display_clamps_and_defines_non_finite() {
        // In range: unchanged.
        assert_eq!(level_dbfs_to_display(0.0), 0.0);
        assert_eq!(level_dbfs_to_display(-60.0), -60.0);
        assert_eq!(level_dbfs_to_display(-6.0206), -6.0206);
        assert_eq!(level_dbfs_to_display(-30.0), -30.0);
        // Finite out of range: clamped to the meter ends.
        assert_eq!(level_dbfs_to_display(3.0), 0.0);
        assert_eq!(level_dbfs_to_display(-90.0), -60.0);
        // Non-finite: NaN and -inf rest at -60, +inf pins full-scale 0.
        assert_eq!(level_dbfs_to_display(f32::NAN), -60.0);
        assert_eq!(level_dbfs_to_display(f32::NEG_INFINITY), -60.0);
        assert_eq!(level_dbfs_to_display(f32::INFINITY), 0.0);
        // Composition: silence (-inf dBFS) rests the meter, full scale pins it.
        assert_eq!(level_dbfs_to_display(peak_level_dbfs(&[0.0])), -60.0);
        assert_eq!(level_dbfs_to_display(rms_level_dbfs(&[1.0])), 0.0);
    }

    #[test]
    fn resolve_record_plan_and_timings_match_web_goldens() {
        // voiceover-logic.test.ts resolveRecordPlan/planTimings cases.
        let plan = resolve_record_plan(&RecordPlanInput {
            playhead_sec: 10.0,
            pre_roll_sec: 3.0,
            punch: false,
            mark_in_sec: 0.0,
            mark_out_sec: 0.0,
        });
        assert_eq!(
            plan,
            RecordPlan {
                punched: false,
                record_start_sec: 10.0,
                record_end_sec: None,
                pre_roll_sec: 3.0,
                play_from_sec: 7.0,
                play_delay_sec: 0.0,
            }
        );
        // Wait-at-0: playhead waits for the pre-roll difference.
        let plan = resolve_record_plan(&RecordPlanInput {
            playhead_sec: 1.0,
            pre_roll_sec: 3.0,
            punch: false,
            mark_in_sec: 0.0,
            mark_out_sec: 0.0,
        });
        assert_eq!((plan.play_from_sec, plan.play_delay_sec), (0.0, 2.0));
        // Punch ignores the playhead; timings auto-stop at Out.
        let plan = resolve_record_plan(&RecordPlanInput {
            playhead_sec: 99.0,
            pre_roll_sec: 2.0,
            punch: true,
            mark_in_sec: 8.0,
            mark_out_sec: 14.5,
        });
        assert_eq!(
            plan,
            RecordPlan {
                punched: true,
                record_start_sec: 8.0,
                record_end_sec: Some(14.5),
                pre_roll_sec: 2.0,
                play_from_sec: 6.0,
                play_delay_sec: 0.0,
            }
        );
        assert_eq!(
            plan_timings(&plan),
            PlanTimings {
                start_after_ms: 2000,
                auto_stop_after_ms: Some(6500),
            }
        );
        // Zero pre-roll starts immediately, no auto-stop unpunched.
        let plan = resolve_record_plan(&RecordPlanInput {
            playhead_sec: 4.5,
            pre_roll_sec: 0.0,
            punch: false,
            mark_in_sec: 0.0,
            mark_out_sec: 0.0,
        });
        assert_eq!(
            plan_timings(&plan),
            PlanTimings {
                start_after_ms: 0,
                auto_stop_after_ms: None,
            }
        );
        // clampPreRoll goldens: round, clamp, non-finite -> default 3.
        assert_eq!(clamp_pre_roll(9.0), 5.0);
        assert_eq!(clamp_pre_roll(-2.0), 0.0);
        assert_eq!(clamp_pre_roll(2.6), 3.0);
        assert_eq!(clamp_pre_roll(f64::NAN), 3.0);
        assert_eq!(clamp_pre_roll(f64::INFINITY), 3.0);
        // countdownSeconds golden sequence.
        let shown: Vec<u32> = [3000.0, 2999.0, 1001.0, 1000.0, 1.0, 0.0, -5.0]
            .iter()
            .map(|&ms| countdown_seconds(ms))
            .collect();
        assert_eq!(shown, vec![3, 3, 2, 1, 1, 0, 0]);
        assert_eq!(countdown_seconds(f64::NAN), 0);
        // Seconds-based helper: ceil, 0 at/below zero.
        assert_eq!(countdown_remaining_sec(0.1), 1);
        assert_eq!(countdown_remaining_sec(2.0), 2);
        assert_eq!(countdown_remaining_sec(2.1), 3);
        assert_eq!(countdown_remaining_sec(0.0), 0);
        assert_eq!(countdown_remaining_sec(-1.0), 0);
        assert_eq!(countdown_remaining_sec(f64::NAN), 0);
    }

    #[test]
    fn peak_level_matches_web_goldens() {
        assert_eq!(peak_level(&[128, 128, 128]), 0.0);
        assert_eq!(peak_level(&[128, 0, 128]), 1.0);
        assert_eq!(peak_level(&[128, 192]), 0.5);
        assert_eq!(peak_level(&[]), 0.0);
        assert_eq!(peak_level(&[255]), 127.0 / 128.0);
    }

    // --- T657: typed errors + NotWiredBackend ------------------------------

    #[test]
    fn voiceover_error_display_codes_and_web_mapping() {
        let not_wired = VoiceoverError::CaptureNotWired;
        assert_eq!(not_wired.code(), "capture-not-wired");
        assert_eq!(not_wired.web_error_kind(), "unsupported");
        assert_eq!(not_wired.to_string(), CAPTURE_NOT_WIRED_ERROR);

        assert_eq!(VoiceoverError::PermissionDenied.code(), "denied");
        assert_eq!(VoiceoverError::PermissionDenied.web_error_kind(), "denied");
        assert!(
            VoiceoverError::PermissionDenied
                .to_string()
                .contains("denied")
        );

        assert_eq!(VoiceoverError::NoDevice.code(), "no-device");
        assert_eq!(
            VoiceoverError::NoDevice.to_string(),
            "No microphone was found."
        );
        let busy = VoiceoverError::DeviceUnavailable("in use".to_string());
        assert_eq!(busy.code(), "no-device");
        assert_eq!(busy.to_string(), "in use");
        assert!(
            VoiceoverError::DeviceUnavailable(String::new())
                .to_string()
                .contains("in use by another application")
        );

        assert_eq!(VoiceoverError::Io("disk full".into()).code(), "failed");
        assert_eq!(VoiceoverError::Io("disk full".into()).to_string(), "disk full");
        assert_eq!(
            VoiceoverError::Io(String::new()).to_string(),
            "Could not start microphone recording."
        );

        let invalid = VoiceoverError::InvalidTransition("StopMonitor on Recording".into());
        assert_eq!(invalid.code(), "invalid-transition");
        assert!(invalid.to_string().contains("StopMonitor on Recording"));

        // Web DOMException.name mapping (voiceover-recorder.ts:244-258).
        assert_eq!(
            VoiceoverError::from_web_error_name("NotAllowedError", "no"),
            VoiceoverError::PermissionDenied
        );
        assert_eq!(
            VoiceoverError::from_web_error_name("SecurityError", "no"),
            VoiceoverError::PermissionDenied
        );
        assert_eq!(
            VoiceoverError::from_web_error_name("NotFoundError", "no"),
            VoiceoverError::NoDevice
        );
        assert_eq!(
            VoiceoverError::from_web_error_name("NotReadableError", "busy"),
            VoiceoverError::DeviceUnavailable("busy".to_string())
        );
        assert_eq!(
            VoiceoverError::from_web_error_name("SomethingElse", "raw"),
            VoiceoverError::Io("raw".to_string())
        );
        // std::io::Error converts to Io.
        let io: VoiceoverError = std::io::Error::new(std::io::ErrorKind::Other, "boom").into();
        assert_eq!(io, VoiceoverError::Io("boom".to_string()));
    }

    #[test]
    fn not_wired_backend_everything_reports_capture_not_wired() {
        let mut backend = NotWiredBackend;
        assert_eq!(
            backend.start_monitor(None),
            Err(VoiceoverError::CaptureNotWired)
        );
        assert_eq!(
            backend.start_monitor(Some("USB Mic")),
            Err(VoiceoverError::CaptureNotWired)
        );
        assert_eq!(
            backend.start_recording(None),
            Err(VoiceoverError::CaptureNotWired)
        );
        assert_eq!(
            backend.start_recording(Some("USB Mic")),
            Err(VoiceoverError::CaptureNotWired)
        );
        assert_eq!(backend.stop(), Err(VoiceoverError::CaptureNotWired));
        // Explicit enumerate_devices override on NotWiredBackend.
        assert_eq!(
            backend.enumerate_devices(),
            Err(VoiceoverError::CaptureNotWired)
        );
        backend.cancel(); // no-op, must never panic

        // Object-safe: the app can hold it as Box<dyn CaptureBackend>.
        let mut boxed: Box<dyn CaptureBackend> = Box::new(NotWiredBackend);
        assert_eq!(
            boxed.start_recording(None),
            Err(VoiceoverError::CaptureNotWired)
        );
        assert_eq!(
            boxed.enumerate_devices(),
            Err(VoiceoverError::CaptureNotWired)
        );
        boxed.cancel();
    }

    // --- T996: CaptureDevice enumeration + refresh_devices ----------------

    /// Fake backend returning a preset enumeration result; the
    /// capture methods stay honestly not-wired.
    struct FakeEnumeratingBackend {
        devices: Result<Vec<CaptureDevice>, VoiceoverError>,
    }

    impl CaptureBackend for FakeEnumeratingBackend {
        fn start_monitor(&mut self, _device: Option<&str>) -> Result<(), VoiceoverError> {
            Err(VoiceoverError::CaptureNotWired)
        }

        fn start_recording(&mut self, _device: Option<&str>) -> Result<(), VoiceoverError> {
            Err(VoiceoverError::CaptureNotWired)
        }

        fn stop(&mut self) -> Result<RecordedTake, VoiceoverError> {
            Err(VoiceoverError::CaptureNotWired)
        }

        fn cancel(&mut self) {}

        fn enumerate_devices(&self) -> Result<Vec<CaptureDevice>, VoiceoverError> {
            self.devices.clone()
        }
    }

    /// Minimal backend implementing only the required methods, so it
    /// relies on the trait's default `enumerate_devices`.
    struct MinimalBackend;

    impl CaptureBackend for MinimalBackend {
        fn start_monitor(&mut self, _device: Option<&str>) -> Result<(), VoiceoverError> {
            Err(VoiceoverError::CaptureNotWired)
        }

        fn start_recording(&mut self, _device: Option<&str>) -> Result<(), VoiceoverError> {
            Err(VoiceoverError::CaptureNotWired)
        }

        fn stop(&mut self) -> Result<RecordedTake, VoiceoverError> {
            Err(VoiceoverError::CaptureNotWired)
        }

        fn cancel(&mut self) {}
    }

    fn capture_device(name: &str, is_default: bool) -> CaptureDevice {
        CaptureDevice {
            name: name.to_string(),
            is_default,
        }
    }

    #[test]
    fn enumerate_devices_default_impl_reports_not_wired() {
        // A backend that never overrides enumerate_devices gets the
        // default Err(CaptureNotWired) -- directly and via trait object.
        let minimal = MinimalBackend;
        assert_eq!(
            minimal.enumerate_devices(),
            Err(VoiceoverError::CaptureNotWired)
        );
        let boxed: Box<dyn CaptureBackend> = Box::new(MinimalBackend);
        assert_eq!(
            boxed.enumerate_devices(),
            Err(VoiceoverError::CaptureNotWired)
        );
        // NotWiredBackend's explicit override reports the same.
        assert_eq!(
            NotWiredBackend.enumerate_devices(),
            Err(VoiceoverError::CaptureNotWired)
        );

        // Refreshing from the default-ing backend records the error
        // and stores nothing.
        let mut panel = VoiceoverPanelState::default();
        assert_eq!(
            panel.refresh_devices(&minimal),
            Err(VoiceoverError::CaptureNotWired)
        );
        assert!(panel.devices.is_empty());
        assert_eq!(panel.devices_error, Some(VoiceoverError::CaptureNotWired));
    }

    #[test]
    fn refresh_devices_stores_fake_backend_devices_in_order() {
        // Deliberately non-alphabetical, default last: stored order
        // must be the backend's order verbatim.
        let expected = vec![
            capture_device("Zebra USB Mic", false),
            capture_device("Alpha Headset", false),
            CaptureDevice::new("  Built-in Microphone  ", true),
        ];
        assert_eq!(expected[2].name, "Built-in Microphone", "new() trims");
        let backend = FakeEnumeratingBackend {
            devices: Ok(expected.clone()),
        };

        let mut panel = VoiceoverPanelState::default();
        assert_eq!(panel.refresh_devices(&backend), Ok(3));
        assert_eq!(panel.devices, expected);
        assert_eq!(panel.devices_error, None);
        assert_eq!(
            panel.device_names(),
            vec![
                "Zebra USB Mic".to_string(),
                "Alpha Headset".to_string(),
                "Built-in Microphone".to_string(),
            ],
            "device_names preserves backend order"
        );
        // Refresh only stores the list: no selection/state side effects.
        assert_eq!(panel.device_name, DEFAULT_DEVICE_NAME);
        assert_eq!(panel.prefs.device_name, None);
        assert_eq!(panel.state, VoiceoverState::Idle);
        assert!(panel.devices[2].is_default);
        assert!(!panel.devices[0].is_default);

        // Same through a boxed trait object.
        let boxed: Box<dyn CaptureBackend> = Box::new(FakeEnumeratingBackend {
            devices: Ok(expected.clone()),
        });
        let mut boxed_panel = VoiceoverPanelState::default();
        assert_eq!(boxed_panel.refresh_devices(&*boxed), Ok(3));
        assert_eq!(boxed_panel.devices, expected);
    }

    #[test]
    fn refresh_devices_empty_list_is_ok_not_error() {
        let mut panel = VoiceoverPanelState::default();
        let empty = FakeEnumeratingBackend { devices: Ok(vec![]) };
        assert_eq!(panel.refresh_devices(&empty), Ok(0));
        assert!(panel.devices.is_empty());
        assert!(panel.device_names().is_empty());
        assert_eq!(panel.devices_error, None);

        // A successful empty refresh also replaces a previous list.
        let populated = FakeEnumeratingBackend {
            devices: Ok(vec![capture_device("USB Mic", true)]),
        };
        assert_eq!(panel.refresh_devices(&populated), Ok(1));
        assert_eq!(panel.refresh_devices(&empty), Ok(0));
        assert!(panel.devices.is_empty());
        assert_eq!(panel.devices_error, None);
    }

    #[test]
    fn refresh_devices_error_keeps_previous_devices_and_records_error() {
        let mut panel = VoiceoverPanelState::default();
        let good = FakeEnumeratingBackend {
            devices: Ok(vec![
                capture_device("USB Mic", false),
                capture_device("Built-in Microphone", true),
            ]),
        };
        assert_eq!(panel.refresh_devices(&good), Ok(2));
        let previous = panel.devices.clone();

        let failure = VoiceoverError::DeviceUnavailable("mic busy".to_string());
        let failing = FakeEnumeratingBackend {
            devices: Err(failure.clone()),
        };
        assert_eq!(panel.refresh_devices(&failing), Err(failure.clone()));
        assert_eq!(panel.devices, previous, "previous list kept intact on Err");
        assert_eq!(
            panel.device_names(),
            vec!["USB Mic".to_string(), "Built-in Microphone".to_string()]
        );
        assert_eq!(panel.devices_error, Some(failure));
        // A failed refresh is not a failed take: lifecycle untouched.
        assert_eq!(panel.state, VoiceoverState::Idle);
        assert_eq!(panel.device_name, DEFAULT_DEVICE_NAME);

        // The next successful refresh replaces the list and clears
        // the recorded error. NoDevice reuses the existing variant.
        let only = FakeEnumeratingBackend {
            devices: Ok(vec![capture_device("Only Mic", true)]),
        };
        assert_eq!(panel.refresh_devices(&only), Ok(1));
        assert_eq!(panel.device_names(), vec!["Only Mic".to_string()]);
        assert_eq!(panel.devices_error, None);

        let no_device = FakeEnumeratingBackend {
            devices: Err(VoiceoverError::NoDevice),
        };
        assert_eq!(
            panel.refresh_devices(&no_device),
            Err(VoiceoverError::NoDevice)
        );
        assert_eq!(panel.device_names(), vec!["Only Mic".to_string()]);
        assert_eq!(panel.devices_error, Some(VoiceoverError::NoDevice));
    }

    #[test]
    fn render_panel_smoke_with_enumerated_devices() {
        use egui::{Context, RawInput};

        let ctx = Context::default();
        let mut panel = VoiceoverPanelState::default();
        let backend = FakeEnumeratingBackend {
            devices: Ok(vec![
                capture_device("USB Mic", false),
                capture_device("Built-in Microphone", true),
            ]),
        };
        assert_eq!(panel.refresh_devices(&backend), Ok(2));
        let _ = ctx.run(RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_voiceover_panel(ui, &mut panel, &|elapsed| fake_mic_level(elapsed));
            });
        });
        // Picker path rendered without disturbing state or selection
        // (no click in a headless frame).
        assert_eq!(panel.state, VoiceoverState::Idle);
        assert_eq!(panel.devices.len(), 2);
        assert_eq!(panel.device_name, DEFAULT_DEVICE_NAME);
        assert_eq!(panel.devices_error, None);
    }

    // --- T2362: device picker options (System default entry) -------------

    #[test]
    fn device_options_table_system_default_current_and_enumerated() {
        // Pure helper table: no cpal, deliberately NOT ignored.
        fn option(label: &str, value: Option<&str>) -> DeviceOption {
            (label.to_string(), value.map(|value| value.to_string()))
        }

        let enumerated = vec![
            capture_device("USB Mic", false),
            CaptureDevice::new("  Built-in Microphone  ", true),
            capture_device("   ", false),
        ];
        let enumerated_options = vec![
            option("System default", None),
            option("USB Mic", Some("USB Mic")),
            option(
                "Built-in Microphone (default)",
                Some("Built-in Microphone"),
            ),
        ];
        // No current selection, blank currents, and the panel's
        // default placeholder all mean System default (`None`);
        // blank enumerated names are skipped (third entry above).
        for current in [None, Some(""), Some("   "), Some(DEFAULT_DEVICE_NAME)] {
            assert_eq!(
                device_options(current, &enumerated),
                enumerated_options,
                "current {current:?}"
            );
        }
        // An enumerated current (even padded) adds no duplicate.
        assert_eq!(
            device_options(Some("  USB Mic  "), &enumerated),
            enumerated_options,
            "enumerated current adds no entry"
        );
        // A remembered device enumeration does not offer is kept
        // verbatim right after System default (the T2303 rule).
        assert_eq!(
            device_options(Some("Gone Mic"), &enumerated),
            vec![
                option("System default", None),
                option("Gone Mic", Some("Gone Mic")),
                option("USB Mic", Some("USB Mic")),
                option(
                    "Built-in Microphone (default)",
                    Some("Built-in Microphone"),
                ),
            ],
            "unplugged remembered device is preserved"
        );
        // Empty enumeration: only System default (plus a remembered
        // current, if any).
        assert_eq!(
            device_options(None, &[]),
            vec![option("System default", None)],
            "empty enumeration, no current"
        );
        assert_eq!(
            device_options(Some("Gone Mic"), &[]),
            vec![
                option("System default", None),
                option("Gone Mic", Some("Gone Mic")),
            ],
            "empty enumeration, remembered current"
        );
    }

    #[test]
    fn device_picker_commit_writes_prefs_device_name_backend_reads() {
        // T2362: the monitor/recording starts read
        // `prefs.device_name` (handed to the backend's
        // `start_monitor`/`start_recording`), so picker commits
        // must land there -- the System default (`None`) entry
        // included. No cpal involved.
        let mut panel = VoiceoverPanelState::default();
        assert_eq!(panel.prefs.device_name, None);

        panel.set_device_name_option(Some("  USB Mic  "));
        assert_eq!(panel.device_name, "USB Mic");
        assert_eq!(panel.prefs.device_name.as_deref(), Some("USB Mic"));

        panel.set_device_name_option(None);
        assert_eq!(panel.device_name, DEFAULT_DEVICE_NAME);
        assert_eq!(panel.prefs.device_name, None);

        for current in [Some("   "), Some(DEFAULT_DEVICE_NAME)] {
            panel.set_device_name_option(Some("USB Mic"));
            panel.set_device_name_option(current);
            assert_eq!(panel.prefs.device_name, None, "current {current:?}");
            assert_eq!(panel.device_name, DEFAULT_DEVICE_NAME);
        }
    }

    #[test]
    #[ignore = "needs audio device: manual only (cpal input enumeration crashes device-less CI runners; see TEST-CRASH-HUNT); manual run: cargo test -p openreel-native-editor -- --ignored device_picker_render_preserves_selection_over_real_enumeration"]
    fn device_picker_render_preserves_selection_over_real_enumeration() {
        // T2362 mirror of the T2303 settings-picker smoke: render
        // over a REAL cpal input enumeration
        // (`CpalCaptureBackend::enumerate_devices`, the in-file
        // input enumerator -- `audio_preview` only enumerates
        // outputs); a no-input frame must leave the stored
        // selection untouched, in particular a remembered device
        // enumeration does not offer. Quarantined like the settings
        // smoke: cpal enumeration crashes device-less CI runners.
        // (The fake-backend picker render above is not ignored: it
        // never touches cpal.)
        use egui::{Context, RawInput};

        let ctx = Context::default();
        let mut panel = VoiceoverPanelState::new("USB Mic");
        let backend = CpalCaptureBackend::new();
        let _ = panel.refresh_devices(&backend);
        let _ = ctx.run(RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_voiceover_panel(ui, &mut panel, &|elapsed| fake_mic_level(elapsed));
            });
        });
        assert_eq!(panel.state, VoiceoverState::Idle);
        assert_eq!(panel.device_name, "USB Mic");
        assert_eq!(panel.prefs.device_name.as_deref(), Some("USB Mic"));
    }

    // --- T657: takes list + panel flows ------------------------------------

    #[test]
    fn takes_accumulate_and_latest_take_tracks_last() {
        let mut panel = VoiceoverPanelState::default();
        assert!(panel.takes.is_empty());
        assert_eq!(panel.latest_take(), None);

        panel.record();
        panel.tick(1.5, &|_| 0.5);
        panel.stop("take1.wav", 1.5);
        assert_eq!(panel.takes.len(), 1, "Stop appending take");
        let latest = panel.latest_take().expect("latest take");
        assert_eq!(latest.path, "take1.wav");
        assert_eq!(latest.duration_sec, 1.5);
        assert_eq!(latest.device, None, "default microphone -> None");

        // Re-record via the two-step save appends a second take.
        panel.record();
        panel.tick(2.0, &|_| 0.5);
        panel.begin_saving("take2.wav", 2.0);
        panel.finish_saving();
        assert_eq!(panel.takes.len(), 2);
        assert_eq!(panel.latest_take().expect("latest").path, "take2.wav");

        // External takes can be added; device blanks sanitize to None.
        panel.add_take(RecordedTake {
            path: "external.wav".to_string(),
            duration_sec: f64::NAN,
            device: Some("  ".to_string()),
        });
        let latest = panel.latest_take().expect("latest");
        assert_eq!(latest.path, "external.wav");
        assert_eq!(latest.duration_sec, 0.0);
        assert_eq!(latest.device, None);

        // Reset discards the live state, not the takes history.
        panel.reset();
        assert!(panel.is_idle());
        assert_eq!(panel.takes.len(), 3);

        // Named device is attributed to takes recorded afterwards.
        let mut named = VoiceoverPanelState::new("USB Mic");
        named.record();
        named.tick(1.0, &|_| 0.5);
        named.stop("named.wav", 1.0);
        assert_eq!(
            named.latest_take().expect("latest").device.as_deref(),
            Some("USB Mic")
        );
        assert_eq!(named.prefs.device_name.as_deref(), Some("USB Mic"));
    }

    #[test]
    fn panel_monitor_countdown_and_start_take_flows() {
        let mut panel = VoiceoverPanelState::default();
        assert!(panel.is_idle());
        assert!(!panel.backend_wired, "not wired by default");

        // Check-level toggle through the panel helpers.
        panel.start_monitor();
        assert!(panel.is_monitoring());
        panel.tick(1.0, &|_| 0.7);
        assert_eq!(panel.mic_level, 0.7, "meter live while monitoring");
        panel.stop_monitor();
        assert!(panel.is_idle());
        assert_eq!(panel.mic_level, 0.0);

        // start_take honors countdown > 0 with a punched plan.
        panel.playhead_sec = 10.0;
        panel.punch_in_sec = Some(2.0);
        panel.punch_out_sec = Some(5.0);
        panel.timeline_duration_sec = 60.0;
        panel.set_countdown_sec(2.0);
        panel.start_take();
        assert_eq!(
            panel.state,
            VoiceoverState::Countdown {
                remaining_sec: 2.0,
                plan: PunchPlan {
                    record_from_sec: 2.0,
                    stop_at_sec: Some(5.0),
                },
            }
        );
        assert!(panel.is_countdown());
        panel.tick(2.0, &|_| 0.5);
        assert!(panel.is_recording(), "countdown elapsed into recording");
        panel.cancel();

        // Countdown pref 0 -> direct legacy Record path.
        panel.set_countdown_sec(0.0);
        panel.start_take();
        assert_eq!(panel.state, recording(0.0));

        // backend_wired flag round-trip; Stop without output_path
        // still fails honestly even after toggling it (the panel
        // itself holds no real backend to drive).
        panel.set_backend_wired(true);
        assert!(panel.backend_wired);
        panel.fail(CAPTURE_NOT_WIRED_ERROR);
        assert!(panel.is_error());
    }

    #[test]
    fn render_panel_smoke_monitoring_and_countdown() {
        use egui::{Context, RawInput};

        let ctx = Context::default();
        let mut panel = VoiceoverPanelState::default();
        panel.start_monitor();
        let _ = ctx.run(RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_voiceover_panel(ui, &mut panel, &|elapsed| fake_mic_level(elapsed));
            });
        });
        assert_eq!(panel.state, VoiceoverState::Monitoring);
        assert!(panel.mic_level > 0.0, "fake sampler drove the monitor meter");

        panel.begin_countdown(3.0, PunchPlan::default());
        let _ = ctx.run(RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_voiceover_panel(ui, &mut panel, &|elapsed| fake_mic_level(elapsed));
            });
        });
        assert!(
            panel.state.is_countdown(),
            "countdown survives a render frame: {:?}",
            panel.state
        );

        // Saving renders its status without sampling the meter.
        let mut saving_panel = VoiceoverPanelState::default();
        saving_panel.record();
        saving_panel.tick(1.0, &|_| 0.5);
        saving_panel.begin_saving("t.wav", 1.0);
        let _ = ctx.run(RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_voiceover_panel(ui, &mut saving_panel, &|elapsed| {
                    fake_mic_level(elapsed)
                });
            });
        });
        assert!(saving_panel.is_saving());
        assert_eq!(saving_panel.mic_level, 0.0);
        assert_eq!(saving_panel.latest_take(), None, "not recorded until Saved");
    }

    // --- T796: take naming / numbering / track choice / listing ----------

    fn recorded_take(path: &str, duration_sec: f64) -> RecordedTake {
        RecordedTake::new(path, duration_sec, None)
    }

    fn recorded_takes(paths: &[&str]) -> Vec<RecordedTake> {
        paths
            .iter()
            .map(|&path| recorded_take(path, 1.0))
            .collect()
    }

    #[test]
    fn take_number_parsing_matches_web_goldens_and_native_stems() {
        // Web goldens (voiceover-logic.test.ts:88-94).
        assert_eq!(parse_take_number("Voice Over Take 12.webm"), Some(12));
        assert_eq!(parse_take_number("Voice Over Take 7"), Some(7));
        assert_eq!(parse_take_number("My Voice Over Take 7"), None);
        assert_eq!(parse_take_number("  Voice Over Take 3.wav  "), Some(3));
        assert_eq!(parse_take_number("Music.mp3"), None);
        assert_eq!(parse_take_number("Voice Over Take "), None);
        assert_eq!(parse_take_number("Voice Over Take 7extra"), None);
        assert_eq!(parse_take_number("Voice Over Take 7."), None);

        // nextTakeNumber goldens over media names (test.ts:88-89), plus
        // the native `take-<n>` file-stem forms.
        assert_eq!(next_take_number(&[]), 1);
        assert_eq!(
            next_take_number(&recorded_takes(&[
                "Music.mp3",
                "Voice Over Take 1.webm",
                "Voice Over Take 4.webm",
                "Voice Over Take 2.webm",
            ])),
            5,
            "web golden: highest existing + 1"
        );
        assert_eq!(
            next_take_number(&recorded_takes(&["takes/take-1.wav"])),
            2
        );
        // Gaps: max + 1, not count + 1.
        assert_eq!(
            next_take_number(&recorded_takes(&[
                "take-1.wav",
                "voiceover-take-10.wav",
                "take-3.wav",
            ])),
            11
        );
        assert_eq!(
            next_take_number(&recorded_takes(&["take-99/take-2.wav"])),
            3,
            "only the file stem counts, not directory numbers"
        );
        // Unparseable stems are ignored (incl. `intake-`, no trailing
        // digits, and a merely-prefixed web name).
        assert_eq!(
            next_take_number(&recorded_takes(&[
                "Music.mp3",
                "take-x.wav",
                "take.wav",
                "take-.wav",
                "intake-99.wav",
                "My Voice Over Take 7.webm",
            ])),
            1
        );
        assert_eq!(
            next_take_number(&recorded_takes(&["take-0.wav"])),
            1,
            "number 0 still yields 1 next"
        );
    }

    #[test]
    fn take_file_name_mirrors_web_recorder_composition() {
        assert_eq!(take_name(3), "Voice Over Take 3", "web golden (test.ts:90)");
        assert_eq!(take_file_name(3, "wav"), "Voice Over Take 3.wav");
        assert_eq!(take_file_name(10, ".webm"), "Voice Over Take 10.webm");
        assert_eq!(take_file_name(10, "  .webm  "), "Voice Over Take 10.webm");
        // Blank ext falls back to the documented native default.
        assert_eq!(take_file_name(1, ""), "Voice Over Take 1.wav");
        assert_eq!(take_file_name(1, "  "), "Voice Over Take 1.wav");
        assert_eq!(DEFAULT_TAKE_EXTENSION, "wav");
        // Round-trip: a generated name numbers the next take after it.
        assert_eq!(
            next_take_number(&[recorded_take(
                &take_file_name(10, "wav"),
                1.0
            )]),
            11
        );
    }

    #[test]
    fn choose_take_track_precedence_matrix() {
        // Preferred (in-range audio) wins over everything.
        assert_eq!(
            choose_take_track(&[true, true, true], Some(0), Some(2)),
            Some(0)
        );
        // Preferred out of range -> existing Voice Over track.
        assert_eq!(
            choose_take_track(&[true, true, true], Some(9), Some(1)),
            Some(1)
        );
        assert_eq!(
            choose_take_track(&[true, true, true], None, Some(1)),
            Some(1),
            "no preferred -> existing Voice Over track"
        );
        // Preferred non-audio -> existing Voice Over track.
        assert_eq!(
            choose_take_track(&[false, true, true], Some(0), Some(2)),
            Some(2)
        );
        // Both invalid/non-audio -> LAST audio track.
        assert_eq!(
            choose_take_track(&[true, false, true], Some(1), Some(1)),
            Some(2)
        );
        assert_eq!(
            choose_take_track(&[false, true, true, false], None, None),
            Some(2),
            "no preferred/Voice Over track -> last audio track"
        );
        assert_eq!(
            choose_take_track(&[true], None, Some(7)),
            Some(0),
            "Voice Over index out of range -> last audio track"
        );
        // No usable audio track -> None: the caller creates a new
        // Voice Over track (web `chooseTakeTrack` "new" placement).
        assert_eq!(choose_take_track(&[false, false], Some(0), Some(1)), None);
        assert_eq!(choose_take_track(&[], Some(0), Some(0)), None);
        assert_eq!(choose_take_track(&[false], None, None), None);
    }

    #[test]
    fn sorted_takes_sorts_by_path_and_dedupes_keeping_first() {
        let input = vec![
            recorded_take("b.wav", 2.0),
            recorded_take("a.wav", 1.0),
            recorded_take("b.wav", 99.0),
            recorded_take("dir/c.wav", 3.0),
            recorded_take("a.wav", 88.0),
        ];
        let sorted = sorted_takes(&input);
        let paths: Vec<&str> = sorted.iter().map(|take| take.path.as_str()).collect();
        assert_eq!(paths, vec!["a.wav", "b.wav", "dir/c.wav"]);
        // Dedupe keeps the FIRST occurrence in input order.
        assert_eq!(sorted[0].duration_sec, 1.0, "first a.wav wins");
        assert_eq!(sorted[1].duration_sec, 2.0, "first b.wav wins");
        assert_eq!(sorted[2].duration_sec, 3.0);
        // Pure: the input slice is untouched (results are clones).
        assert_eq!(input.len(), 5);
        assert_eq!(input[0].path, "b.wav");

        assert!(sorted_takes(&[]).is_empty());
        let single = vec![recorded_take("only.wav", 4.0)];
        assert_eq!(sorted_takes(&single), single);

        // No name filtering (unlike web listVoiceOverTakes): every
        // RecordedTake is already a take, listed by path.
        let mixed = recorded_takes(&["z.wav", "Music.mp3", "a.wav"]);
        let sorted_mixed = sorted_takes(&mixed);
        let paths: Vec<&str> = sorted_mixed
            .iter()
            .map(|take| take.path.as_str())
            .collect();
        assert_eq!(paths, vec!["Music.mp3", "a.wav", "z.wav"]);
    }

    // --- T2062: aggregate durations over takes ---------------------------

    #[test]
    fn takes_total_duration_sums_sanitized_and_skips_invalid() {
        assert_eq!(takes_total_duration_sec(&[]), 0.0);
        // Struct literals (not `recorded_take`/`RecordedTake::new`) so
        // genuinely invalid stored durations reach the helper as-is;
        // the `::new` route collapses the same values to the `0.0`
        // invalid sentinel and is skipped identically (below).
        let raw = |duration_sec: f64| RecordedTake {
            path: "take.wav".to_string(),
            duration_sec,
            device: None,
        };
        let takes = vec![
            raw(1.5),
            raw(f64::NAN),
            raw(2.25),
            raw(f64::INFINITY),
            raw(-3.0),
            raw(f64::NEG_INFINITY),
            raw(0.0),
            raw(0.5),
        ];
        assert_eq!(
            takes_total_duration_sec(&takes),
            4.25,
            "only the finite positive durations are summed"
        );
        let all_invalid = vec![
            raw(f64::NAN),
            raw(f64::INFINITY),
            raw(-1.0),
            raw(0.0),
        ];
        assert_eq!(takes_total_duration_sec(&all_invalid), 0.0);
        assert_eq!(
            takes_total_duration_sec(&[
                recorded_take("a.wav", 1.0),
                recorded_take("b.wav", f64::NAN),
                recorded_take("c.wav", 2.0),
            ]),
            3.0,
            "invalid durations collapsed to 0.0 by ::new are skipped too"
        );
    }

    #[test]
    fn longest_take_index_max_ties_first_and_none_when_all_invalid() {
        let raw = |duration_sec: f64| RecordedTake {
            path: "take.wav".to_string(),
            duration_sec,
            device: None,
        };
        assert_eq!(longest_take_index(&[]), None);
        assert_eq!(
            longest_take_index(&[
                raw(f64::NAN),
                raw(f64::INFINITY),
                raw(f64::NEG_INFINITY),
                raw(-1.0),
                raw(0.0),
            ]),
            None,
            "every take invalid/empty -> None"
        );
        assert_eq!(
            longest_take_index(&[
                recorded_take("a.wav", f64::NAN),
                recorded_take("b.wav", -2.0),
                recorded_take("c.wav", 0.0),
            ]),
            None,
            "invalid collapsed to 0.0 by ::new is still all-invalid"
        );
        assert_eq!(longest_take_index(&[raw(1.0)]), Some(0));
        // Invalid entries (incl. +inf) never win; index is into the
        // original slice, invalid takes included.
        assert_eq!(
            longest_take_index(&[
                raw(1.0),
                raw(f64::NAN),
                raw(4.0),
                raw(f64::INFINITY),
                raw(2.0),
            ]),
            Some(2)
        );
        assert_eq!(
            longest_take_index(&[raw(f64::NAN), raw(0.5), raw(0.25)]),
            Some(1)
        );
        // Ties go to the first take with the maximum duration.
        assert_eq!(
            longest_take_index(&[raw(1.0), raw(3.0), raw(3.0), raw(2.0)]),
            Some(1),
            "first of the tied longest takes wins"
        );
        assert_eq!(
            longest_take_index(&[raw(2.0), raw(2.0)]),
            Some(0),
            "equal pair -> first index"
        );
    }

    // --- T2111: take duration labels -------------------------------------

    #[test]
    fn take_duration_label_matches_recording_elapsed_label() {
        // Struct literals (not `recorded_take`/`RecordedTake::new`) so
        // genuinely invalid stored durations reach the helper as-is:
        // the label reads the raw `duration_sec` through
        // `recording_elapsed_label` (T1928) -> `format_timecode`
        // sanitization, not the private `sanitized_take_duration_sec`
        // (T2062) skip-filter the aggregate helpers use. Pinning the
        // delegate's exact behavior: `mm:ss.s`, with
        // negative/non-finite input sanitizing to `"00:00.0"`.
        let raw = |duration_sec: f64| RecordedTake {
            path: "take.wav".to_string(),
            duration_sec,
            device: None,
        };
        for (duration_sec, expected) in [
            (0.0, "00:00.0"),
            (65.5, "01:05.5"),
            (600.0, "10:00.0"),
            (-2.0, "00:00.0"),
            (f64::NAN, "00:00.0"),
            (f64::INFINITY, "00:00.0"),
            (f64::NEG_INFINITY, "00:00.0"),
        ] {
            assert_eq!(
                take_duration_label(&raw(duration_sec)),
                expected,
                "duration {duration_sec}"
            );
            assert_eq!(
                take_duration_label(&raw(duration_sec)),
                recording_elapsed_label(duration_sec),
                "duration {duration_sec} labels exactly as the delegate does"
            );
        }
        // Takes built via `RecordedTake::new` (invalid durations
        // collapsed to `0.0` there) label identically.
        assert_eq!(
            take_duration_label(&recorded_take("a.wav", f64::NAN)),
            "00:00.0"
        );
        assert_eq!(
            take_duration_label(&recorded_take("b.wav", -1.0)),
            "00:00.0"
        );
        assert_eq!(
            take_duration_label(&recorded_take("c.wav", 65.5)),
            "01:05.5"
        );
    }

    #[test]
    fn takes_duration_labels_maps_each_take_in_order() {
        let raw = |duration_sec: f64| RecordedTake {
            path: "take.wav".to_string(),
            duration_sec,
            device: None,
        };
        assert!(takes_duration_labels(&[]).is_empty());
        assert_eq!(
            takes_duration_labels(&[raw(65.5)]),
            vec!["01:05.5".to_string()]
        );
        let takes = vec![
            raw(0.0),
            raw(65.5),
            raw(f64::NAN),
            raw(-2.0),
            raw(f64::INFINITY),
            raw(600.0),
        ];
        let labels = takes_duration_labels(&takes);
        // One label per take, in input order: invalid takes are
        // labeled (`"00:00.0"` via the delegate), not skipped as
        // the T2062 aggregates skip them.
        assert_eq!(
            labels,
            vec![
                "00:00.0".to_string(),
                "01:05.5".to_string(),
                "00:00.0".to_string(),
                "00:00.0".to_string(),
                "00:00.0".to_string(),
                "10:00.0".to_string(),
            ]
        );
        assert_eq!(labels.len(), takes.len());
        // Pure: the input slice is untouched.
        assert!(takes[2].duration_sec.is_nan());
    }

    // --- T2130: take device label ---------------------------------------

    #[test]
    fn take_device_label_trims_and_falls_back_to_default() {
        // Struct literals (not `recorded_take`/`RecordedTake::new`) so
        // blank stored devices reach the helper as-is:
        // `RecordedTake::new` would already collapse blank -> `None`
        // and trim the rest. `None`/blank -> `DEFAULT_DEVICE_NAME`
        // ("Default microphone", T2068); non-blank -> trimmed clone,
        // interior whitespace preserved.
        let raw = |device: Option<&str>| RecordedTake {
            path: "take.wav".to_string(),
            duration_sec: 1.0,
            device: device.map(|name| name.to_string()),
        };
        for (device, expected) in [
            (None, DEFAULT_DEVICE_NAME),
            (Some(""), DEFAULT_DEVICE_NAME),
            (Some("   "), DEFAULT_DEVICE_NAME),
            (Some(" \t\n "), DEFAULT_DEVICE_NAME),
            (Some("USB Microphone"), "USB Microphone"),
            (Some("  USB Microphone  "), "USB Microphone"),
            (Some("\tBlue Yeti\n"), "Blue Yeti"),
            (Some("  Blue   Yeti  "), "Blue   Yeti"),
            (Some(DEFAULT_DEVICE_NAME), DEFAULT_DEVICE_NAME),
        ] {
            assert_eq!(
                take_device_label(&raw(device)),
                expected,
                "device {device:?}"
            );
        }
        // Takes built via `RecordedTake::new` (blank already `None`,
        // non-blank already trimmed there) label identically.
        assert_eq!(
            take_device_label(&RecordedTake::new("a.wav", 1.0, None)),
            DEFAULT_DEVICE_NAME
        );
        assert_eq!(
            take_device_label(&RecordedTake::new(
                "b.wav",
                1.0,
                Some("   ".to_string())
            )),
            DEFAULT_DEVICE_NAME
        );
        assert_eq!(
            take_device_label(&RecordedTake::new(
                "c.wav",
                1.0,
                Some("  USB Microphone  ".to_string())
            )),
            "USB Microphone"
        );
        // Pure: the input take is untouched.
        let take = raw(Some("  USB Microphone  "));
        assert_eq!(take_device_label(&take), "USB Microphone");
        assert_eq!(take.device.as_deref(), Some("  USB Microphone  "));
    }

    // --- T2083: takes sorted by duration --------------------------------

    #[test]
    fn takes_sorted_by_duration_orders_ties_and_invalid() {
        let raw = |duration_sec: f64| RecordedTake {
            path: "take.wav".to_string(),
            duration_sec,
            device: None,
        };
        assert!(takes_sorted_by_duration_desc(&[]).is_empty());
        assert!(takes_sorted_by_duration_asc(&[]).is_empty());
        assert_eq!(takes_sorted_by_duration_desc(&[raw(1.0)]), vec![0]);
        assert_eq!(takes_sorted_by_duration_asc(&[raw(f64::NAN)]), vec![0]);

        // Struct literals so genuinely invalid durations reach the
        // helper as-is; `RecordedTake::new` collapses the same values
        // to the `0.0` invalid sentinel, which sorts identically
        // (asserted below).
        //   idx:  0    1    2    3    4     5    6     7     8
        let takes = vec![
            raw(2.0),
            raw(1.0),
            raw(3.0),
            raw(2.0),
            raw(f64::NAN),
            raw(0.0),
            raw(-1.0),
            raw(f64::INFINITY),
            raw(1.0),
        ];
        // Descending: 3.0, the 2.0 tie in slice order, the 1.0 tie in
        // slice order, then every invalid take as 0.0 LAST, still in
        // slice order. (+infinity sanitizes to 0.0 -- it does not win.)
        assert_eq!(
            takes_sorted_by_duration_desc(&takes),
            vec![2, 0, 3, 1, 8, 4, 5, 6, 7]
        );
        // Ascending: every invalid take as 0.0 FIRST in slice order,
        // then 1.0, 2.0, and 3.0 groups, each in slice order. This is
        // not `desc().rev()` (which would be [7, 6, 5, 4, 8, 1, 3, 0, 2]
        // and would flip every tie group).
        assert_eq!(
            takes_sorted_by_duration_asc(&takes),
            vec![4, 5, 6, 7, 1, 8, 0, 3, 2]
        );
        // Pure: the input slice is untouched.
        assert_eq!(takes[2].duration_sec, 3.0);
        assert!(takes[4].duration_sec.is_nan());

        // Invalid values collapsed to 0.0 by `RecordedTake::new` sort
        // as 0.0 too: last descending, first ascending.
        let collapsed = vec![
            recorded_take("a.wav", f64::NAN),
            recorded_take("b.wav", 5.0),
            recorded_take("c.wav", -2.0),
        ];
        assert_eq!(takes_sorted_by_duration_desc(&collapsed), vec![1, 0, 2]);
        assert_eq!(takes_sorted_by_duration_asc(&collapsed), vec![0, 2, 1]);
    }

    // --- T2067: take file sizes ------------------------------------------

    #[test]
    fn format_take_size_bytes_scales_binary_units() {
        // Below 1 KiB: exact bytes, no unit scaling.
        assert_eq!(format_take_size_bytes(0), "0 B");
        assert_eq!(format_take_size_bytes(512), "512 B");
        assert_eq!(format_take_size_bytes(1023), "1023 B");
        // At/above 1 KiB: one decimal in the largest 1024-based unit
        // that keeps the value >= 1.
        assert_eq!(format_take_size_bytes(1024), "1.0 KiB");
        assert_eq!(format_take_size_bytes(1536), "1.5 KiB");
        assert_eq!(format_take_size_bytes(1024 * 1024), "1.0 MiB");
        assert_eq!(format_take_size_bytes(20 * 1024 * 1024 * 1024), "20.0 GiB");
        assert_eq!(format_take_size_bytes(1024 * 1024 * 1024 * 1024), "1.0 TiB");
        assert!(
            format_take_size_bytes(u64::MAX).ends_with(" PiB"),
            "huge totals cap at PiB: {}",
            format_take_size_bytes(u64::MAX)
        );
    }

    #[test]
    fn take_file_size_reads_temp_file_sizes() {
        let cases: [(u64, &str); 4] = [
            (0, "0 B"),
            (512, "512 B"),
            (1536, "1.5 KiB"),
            (1024 * 1024, "1.0 MiB"),
        ];
        for (size, expected_label) in cases {
            let path = std::env::temp_dir().join(format!(
                "openreel-voiceover-t2067-{size}-{}.wav",
                std::process::id()
            ));
            let _ = std::fs::remove_file(&path);
            std::fs::write(&path, vec![0u8; size as usize]).expect("write temp take");
            let bytes = take_file_size_bytes(&path);
            let label = take_file_size_label(&path);
            let _ = std::fs::remove_file(&path);
            assert_eq!(bytes, Some(size), "size of {size}-byte temp take");
            assert_eq!(label, expected_label, "label of {size}-byte temp take");
        }
    }

    #[test]
    fn take_file_size_missing_file_is_none_and_unknown_label() {
        let path = std::env::temp_dir().join(format!(
            "openreel-voiceover-t2067-missing-{}.wav",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        assert_eq!(take_file_size_bytes(&path), None, "missing take has no size");
        assert_eq!(
            take_file_size_label(&path),
            "unknown size",
            "missing take labels exactly as unknown size"
        );
    }

    // --- T2162: total take sizes + missing-file count --------------------

    #[test]
    fn takes_total_size_and_missing_count_pin_semantics() {
        // Empty slice: total is `None` (no takes to total -- distinct
        // from a genuine zero-byte total) and nothing is missing.
        assert_eq!(
            takes_total_size_bytes(&[]),
            None,
            "empty takes have no total size"
        );
        assert_eq!(
            takes_missing_file_count(&[]),
            0,
            "empty takes have no missing files"
        );

        // Temp-file fixtures mirroring the T2067 tests above: unique
        // per-process names under the shared temp dir, removed first.
        let pid = std::process::id();
        let make_path = |label: &str| {
            std::env::temp_dir().join(format!("openreel-voiceover-t2162-{label}-{pid}.wav"))
        };
        let present_a = make_path("a-512");
        let present_b = make_path("b-1536");
        let present_zero = make_path("zero");
        let missing_a = make_path("missing-a");
        let missing_b = make_path("missing-b");
        for path in [
            &present_a,
            &present_b,
            &present_zero,
            &missing_a,
            &missing_b,
        ] {
            let _ = std::fs::remove_file(path);
        }
        std::fs::write(&present_a, vec![0u8; 512]).expect("write temp take a");
        std::fs::write(&present_b, vec![0u8; 1536]).expect("write temp take b");
        std::fs::write(&present_zero, Vec::<u8>::new()).expect("write empty temp take");

        let take = |path: &Path| recorded_take(&path.to_string_lossy(), 1.0);
        let present_only = vec![take(&present_a), take(&present_b)];
        let mixed = vec![
            take(&present_a),
            take(&missing_a),
            take(&present_b),
            take(&missing_b),
        ];
        let all_missing = vec![take(&missing_a), take(&missing_b)];
        let zero_only = vec![take(&present_zero)];
        let duplicates = vec![take(&present_a), take(&present_a)];

        // Snapshot every result before cleaning up the fixtures.
        let results = [
            (
                takes_total_size_bytes(&present_only),
                takes_missing_file_count(&present_only),
            ),
            (
                takes_total_size_bytes(&mixed),
                takes_missing_file_count(&mixed),
            ),
            (
                takes_total_size_bytes(&all_missing),
                takes_missing_file_count(&all_missing),
            ),
            (
                takes_total_size_bytes(&zero_only),
                takes_missing_file_count(&zero_only),
            ),
            (
                takes_total_size_bytes(&duplicates),
                takes_missing_file_count(&duplicates),
            ),
        ];
        for path in [&present_a, &present_b, &present_zero] {
            let _ = std::fs::remove_file(path);
        }

        // Present only: the plain sum, nothing missing.
        assert_eq!(results[0], (Some(512 + 1536), 0));
        // Mixed: missing takes contribute 0 to the sum and are counted.
        assert_eq!(results[1], (Some(512 + 1536), 2));
        // All missing (non-empty): pinned T2162 choice -- `Some(0)`,
        // not `None`; only the missing count reveals it.
        assert_eq!(results[2], (Some(0), 2));
        // Present zero-byte file: same `Some(0)` total as all-missing,
        // but a missing count of 0 tells the two apart.
        assert_eq!(results[3], (Some(0), 0));
        // Duplicated path: counted once per occurrence.
        assert_eq!(results[4], (Some(512 + 512), 0));
        // Pure: the input slices are untouched.
        assert_eq!(mixed[1].path, missing_a.to_string_lossy().into_owned());
        assert_eq!(takes_missing_file_count(&all_missing), 2);
    }

    // --- T882: punch-crossing tracker -----------------------------------

    fn punch_tracker(record_from_sec: f64, stop_at_sec: Option<f64>) -> PunchCrossingTracker {
        let mut tracker = PunchCrossingTracker::new();
        tracker.set_plan(Some(PunchPlan {
            record_from_sec,
            stop_at_sec,
        }));
        tracker
    }

    #[test]
    fn punch_crossing_forward_enter_then_reached_out() {
        let mut tracker = punch_tracker(5.0, Some(8.0));
        // First finite sample is only the baseline (previous sample).
        assert_eq!(tracker.observe(4.0), None, "baseline before punch");
        assert_eq!(tracker.observe(4.9), None);
        assert_eq!(
            tracker.observe(5.0),
            Some(PunchCrossing::EnteredPunch),
            "exactly at In counts as entered"
        );
        assert_eq!(tracker.observe(6.0), None, "inside: no repeat");
        assert_eq!(
            tracker.observe(8.0),
            Some(PunchCrossing::ReachedPunchOut),
            "exactly at Out counts as reached"
        );
        assert_eq!(tracker.observe(9.0), None, "beyond Out: no repeat");

        // First sample already beyond Out is a baseline, not a crossing.
        let mut late_start = punch_tracker(5.0, Some(8.0));
        assert_eq!(late_start.observe(9.0), None);
        assert_eq!(late_start.observe(9.5), None);

        // Unpunched plan: Entered can fire, Reached/Exited never do.
        let mut unpunched = punch_tracker(5.0, None);
        assert_eq!(unpunched.observe(4.0), None);
        assert_eq!(unpunched.observe(5.5), Some(PunchCrossing::EnteredPunch));
        assert_eq!(unpunched.observe(99.0), None);
    }

    #[test]
    fn punch_crossing_seek_jump_over_both_stop_wins() {
        let mut tracker = punch_tracker(5.0, Some(8.0));
        assert_eq!(tracker.observe(1.0), None, "baseline before punch");
        // One tick crosses In and Out: stop wins so auto-stop fires.
        assert_eq!(
            tracker.observe(10.0),
            Some(PunchCrossing::ReachedPunchOut),
            "jump over the whole punch reports ReachedPunchOut, not EnteredPunch"
        );
        assert_eq!(tracker.observe(11.0), None, "no repeat after the jump");
    }

    #[test]
    fn punch_crossing_backward_exit_over_stop() {
        let mut tracker = punch_tracker(5.0, Some(8.0));
        assert_eq!(tracker.observe(9.0), None, "baseline beyond Out");
        assert_eq!(
            tracker.observe(7.0),
            Some(PunchCrossing::ExitedPunch),
            "seek back across Out, landing inside the punch"
        );
        assert_eq!(tracker.observe(6.0), None, "still inside: no repeat");
        assert_eq!(
            tracker.observe(10.0),
            Some(PunchCrossing::ReachedPunchOut),
            "forward across Out again"
        );
        assert_eq!(
            tracker.observe(1.0),
            Some(PunchCrossing::ExitedPunch),
            "jump back over the whole punch reports the single ExitedPunch edge"
        );
        assert_eq!(tracker.observe(0.5), None);
    }

    #[test]
    fn punch_crossing_no_plan_tracks_prev_but_never_fires() {
        let mut tracker = PunchCrossingTracker::new();
        for playhead in [0.0, 5.0, 8.0, 100.0, 0.0] {
            assert_eq!(
                tracker.observe(playhead),
                None,
                "no plan installed at {playhead}"
            );
        }
        // Even a backward move that would cross a stop never fires
        // while unplanned; prev is still tracked (proven in the
        // mid-play test below).
        assert_eq!(tracker.observe(3.0), None);
    }

    #[test]
    fn punch_crossing_plan_set_mid_play_uses_kept_prev() {
        let mut tracker = PunchCrossingTracker::new();
        assert_eq!(tracker.observe(2.0), None, "baseline, no plan");
        assert_eq!(tracker.observe(4.0), None, "still no plan; prev = 4");
        tracker.set_plan(Some(PunchPlan {
            record_from_sec: 5.0,
            stop_at_sec: Some(8.0),
        }));
        assert_eq!(tracker.observe(4.5), None, "prev 4 and now 4.5 both < In");
        assert_eq!(
            tracker.observe(5.0),
            Some(PunchCrossing::EnteredPunch),
            "kept prev is compared against the newly installed plan"
        );
        // Replacing the plan mid-play evaluates the next tick against
        // the NEW thresholds (old In at 5 already passed by prev = 5).
        tracker.set_plan(Some(PunchPlan {
            record_from_sec: 6.5,
            stop_at_sec: Some(9.0),
        }));
        assert_eq!(tracker.observe(6.0), None, "6.0 < new In 6.5");
        assert_eq!(tracker.observe(6.5), Some(PunchCrossing::EnteredPunch));
        assert_eq!(
            tracker.observe(9.0),
            Some(PunchCrossing::ReachedPunchOut),
            "new Out at 9"
        );
        // Clearing the plan stops firing but keeps tracking prev, so
        // re-installing compares against the last unplanned sample.
        tracker.set_plan(None);
        assert_eq!(tracker.observe(1.0), None, "no plan: prev = 1");
        tracker.set_plan(Some(PunchPlan {
            record_from_sec: 5.0,
            stop_at_sec: Some(8.0),
        }));
        assert_eq!(tracker.observe(4.0), None, "prev 1 -> 4: still before In");
        assert_eq!(tracker.observe(5.0), Some(PunchCrossing::EnteredPunch));

        // Installing a plan while already inside it fires nothing
        // spurious: prev is already at/after the new In.
        let mut inside = PunchCrossingTracker::new();
        assert_eq!(inside.observe(6.0), None, "baseline, no plan");
        inside.set_plan(Some(PunchPlan {
            record_from_sec: 5.0,
            stop_at_sec: Some(8.0),
        }));
        assert_eq!(inside.observe(7.0), None, "already inside the new punch");
        assert_eq!(inside.observe(8.0), Some(PunchCrossing::ReachedPunchOut));
    }

    #[test]
    fn punch_crossing_non_finite_playhead_ignored_without_state_change() {
        let mut tracker = punch_tracker(5.0, Some(8.0));
        assert_eq!(tracker.observe(4.0), None, "baseline; prev = 4");
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(
                tracker.observe(bad),
                None,
                "non-finite {bad} is ignored"
            );
        }
        assert_eq!(
            tracker.observe(5.0),
            Some(PunchCrossing::EnteredPunch),
            "prev is still 4: the bad samples changed nothing"
        );
        // A finite negative is NOT ignored: it sanitizes to 0.0 and
        // becomes the new prev sample (re-entering then fires again).
        assert_eq!(tracker.observe(6.0), None, "inside the punch");
        assert_eq!(tracker.observe(-2.0), None, "sanitized to 0; prev = 0");
        assert_eq!(tracker.observe(5.5), Some(PunchCrossing::EnteredPunch));
    }

    #[test]
    fn punch_crossing_reset_clears_prev_and_plan() {
        let mut tracker = punch_tracker(5.0, Some(8.0));
        assert_eq!(tracker.observe(4.0), None);
        assert_eq!(tracker.observe(6.0), Some(PunchCrossing::EnteredPunch));

        tracker.reset();
        // Would be ReachedPunchOut if prev (= 6) and plan were kept.
        assert_eq!(tracker.observe(9.0), None, "post-reset baseline");
        // Would be ExitedPunch if the plan had survived reset.
        assert_eq!(tracker.observe(7.0), None, "plan cleared by reset");

        // Re-arming after reset works from the tracked prev (= 7).
        tracker.set_plan(Some(PunchPlan {
            record_from_sec: 5.0,
            stop_at_sec: Some(8.0),
        }));
        assert_eq!(
            tracker.observe(9.0),
            Some(PunchCrossing::ReachedPunchOut),
            "prev 7 kept across set_plan after reset"
        );
    }

    #[test]
    fn is_auto_stop_only_for_reached_punch_out() {
        assert!(is_auto_stop(Some(PunchCrossing::ReachedPunchOut)));
        assert!(!is_auto_stop(Some(PunchCrossing::EnteredPunch)));
        assert!(!is_auto_stop(Some(PunchCrossing::ExitedPunch)));
        assert!(!is_auto_stop(None));
    }

    #[test]
    fn panel_observe_playhead_delegates_to_tracker() {
        let mut panel = VoiceoverPanelState::default();
        assert_eq!(
            panel.punch_crossing_tracker,
            PunchCrossingTracker::new(),
            "field initialized in the Default constructor"
        );
        panel.punch_crossing_tracker.set_plan(Some(PunchPlan {
            record_from_sec: 5.0,
            stop_at_sec: Some(8.0),
        }));
        assert_eq!(panel.observe_playhead(4.0), None, "baseline");
        assert_eq!(
            panel.observe_playhead(5.0),
            Some(PunchCrossing::EnteredPunch)
        );
        let crossing = panel.observe_playhead(8.0);
        assert_eq!(crossing, Some(PunchCrossing::ReachedPunchOut));
        assert!(is_auto_stop(crossing), "integrator auto-stop signal");
        assert_eq!(panel.observe_playhead(f64::NAN), None, "non-finite ignored");
        // Observing never drives the lifecycle state machine.
        assert!(panel.is_idle());
    }

    // --- T1046: CpalCaptureBackend pure helpers (no hardware) ------------

    #[test]
    fn resolve_device_name_exact_trim_and_fallbacks() {
        let available = vec![
            "  USB Mic  ".to_string(),
            "Built-in Mic".to_string(),
        ];
        // Exact match wins, trimmed on both sides.
        assert_eq!(
            resolve_device_name(Some("USB Mic"), &available, Some("Built-in Mic")),
            Some("USB Mic".to_string())
        );
        assert_eq!(
            resolve_device_name(Some("  USB Mic  "), &available, Some("Built-in Mic")),
            Some("USB Mic".to_string()),
            "requested name is trimmed before matching"
        );
        // Requested device vanished -> system-default retry (research
        // section 7), even when the default is absent from the list.
        assert_eq!(
            resolve_device_name(Some("Gone Mic"), &available, Some("Built-in Mic")),
            Some("Built-in Mic".to_string())
        );
        assert_eq!(
            resolve_device_name(Some("Gone Mic"), &[], Some("Built-in Mic")),
            Some("Built-in Mic".to_string())
        );
        // No request / blank / the panel placeholder -> default.
        for requested in [None, Some(""), Some("   "), Some(DEFAULT_DEVICE_NAME)] {
            assert_eq!(
                resolve_device_name(requested, &available, Some("Built-in Mic")),
                Some("Built-in Mic".to_string()),
                "requested {requested:?} means system default"
            );
        }
        // Default is trimmed too.
        assert_eq!(
            resolve_device_name(None, &available, Some("  Built-in Mic ")),
            Some("Built-in Mic".to_string())
        );
        // No default known -> first usable enumerated device.
        assert_eq!(
            resolve_device_name(Some("Gone Mic"), &available, None),
            Some("USB Mic".to_string()),
            "unlabelled fallback is the first available (trimmed)"
        );
        assert_eq!(
            resolve_device_name(None, &["".to_string(), " USB ".to_string()], None),
            Some("USB".to_string()),
            "blank available entries are skipped"
        );
        // Nothing usable anywhere -> None (caller falls back/errors).
        assert_eq!(resolve_device_name(None, &[], None), None);
        assert_eq!(resolve_device_name(Some("Gone"), &[], None), None);
        assert_eq!(
            resolve_device_name(None, &["  ".to_string()], Some("   ")),
            None
        );
    }

    // --- T2025: pick_input_device over enumerated CaptureDevices ----------
    // Mirrors audio_preview::resolve_output_device_name_table (T1711),
    // adapted from AudioDeviceInfo to CaptureDevice.

    #[test]
    fn pick_input_device_table() {
        let empty: Vec<CaptureDevice> = Vec::new();
        assert_eq!(pick_input_device(&empty, None), None);
        assert_eq!(pick_input_device(&empty, Some("")), None);
        assert_eq!(pick_input_device(&empty, Some("   ")), None);
        assert_eq!(pick_input_device(&empty, Some("USB Mic")), None);

        let with_default = vec![
            capture_device("USB Mic", false),
            capture_device("Built-in Mic", true),
            capture_device("Headphones", false),
        ];
        // None/blank -> the marked default.
        for requested in [None, Some(""), Some("   ")] {
            assert_eq!(
                pick_input_device(&with_default, requested),
                Some("Built-in Mic".to_string()),
                "{requested:?}"
            );
        }
        // Exact (case-sensitive) matches; the request is trimmed first.
        assert_eq!(
            pick_input_device(&with_default, Some("USB Mic")),
            Some("USB Mic".to_string())
        );
        assert_eq!(
            pick_input_device(&with_default, Some("  Headphones  ")),
            Some("Headphones".to_string())
        );
        // Unknown / differently-cased names -> None: NO silent
        // substitution (unlike resolve_device_name's vanished-device
        // retry above), even though a marked default exists -- the
        // caller falls back explicitly, e.g. by re-calling with None.
        assert_eq!(pick_input_device(&with_default, Some("Gone Mic")), None);
        assert_eq!(
            pick_input_device(&with_default, Some("built-in mic")),
            None,
            "matching is case-sensitive"
        );
        // The panel placeholder is an ordinary name here: it matches
        // only a device literally so named, else None.
        assert_eq!(
            pick_input_device(&with_default, Some(DEFAULT_DEVICE_NAME)),
            None
        );

        // No marked default -> first usable device (blank entries skipped).
        let no_default = vec![
            capture_device("  ", false),
            capture_device("USB Mic", false),
            capture_device("Built-in Mic", false),
        ];
        assert_eq!(
            pick_input_device(&no_default, None),
            Some("USB Mic".to_string())
        );
        assert_eq!(
            pick_input_device(&no_default, Some("  ")),
            Some("USB Mic".to_string())
        );
        assert_eq!(
            pick_input_device(&no_default, Some("Built-in Mic")),
            Some("Built-in Mic".to_string())
        );

        // Multiple marked defaults (fake list) -> the first marked one
        // with a usable name (a blank marked entry is skipped).
        let multi_default = vec![
            capture_device("A", false),
            capture_device("  ", true),
            capture_device("B", true),
            capture_device("C", true),
        ];
        assert_eq!(
            pick_input_device(&multi_default, None),
            Some("B".to_string())
        );

        // Real enumeration output is already trimmed; padded/blank fake
        // names are canonicalised/skipped by the pure helper.
        let padded = vec![
            capture_device("  ", true),
            capture_device("  USB Mic  ", false),
        ];
        assert_eq!(
            pick_input_device(&padded, None),
            Some("USB Mic".to_string())
        );
        assert_eq!(
            pick_input_device(&padded, Some("USB Mic")),
            Some("USB Mic".to_string())
        );
        assert_eq!(
            pick_input_device(&padded, Some("  USB Mic  ")),
            Some("USB Mic".to_string())
        );
    }

    #[test]
    fn sample_conversions_cover_formats_and_edges() {
        // f32 -> PCM16: symmetric full scale, saturation, NaN->silence.
        assert_eq!(f32_to_i16_pcm(0.0), 0);
        assert_eq!(f32_to_i16_pcm(1.0), 32767);
        assert_eq!(f32_to_i16_pcm(-1.0), -32767);
        assert_eq!(f32_to_i16_pcm(0.5), 16384);
        assert_eq!(f32_to_i16_pcm(-0.5), -16384);
        assert_eq!(f32_to_i16_pcm(0.25), 8192);
        assert_eq!(f32_to_i16_pcm(2.0), 32767, "over-range saturates");
        assert_eq!(f32_to_i16_pcm(-2.0), -32767);
        assert_eq!(f32_to_i16_pcm(f32::NAN), 0);
        assert_eq!(f32_to_i16_pcm(f32::INFINITY), 32767);
        assert_eq!(f32_to_i16_pcm(f32::NEG_INFINITY), -32767);

        // i16 is exact in both directions.
        assert_eq!(32767i16.to_normalized_f32(), 32767.0 / 32768.0);
        assert_eq!((-32768i16).to_normalized_f32(), -1.0);
        assert_eq!((-32768i16).to_i16_pcm(), -32768);
        assert_eq!(12345i16.to_i16_pcm(), 12345);

        // Unsigned formats re-centre on their origin.
        assert_eq!(32768u16.to_normalized_f32(), 0.0);
        assert_eq!(32768u16.to_i16_pcm(), 0);
        assert_eq!(65535u16.to_i16_pcm(), 32767);
        assert_eq!(0u16.to_i16_pcm(), -32768);
        assert_eq!(128u8.to_normalized_f32(), 0.0);
        assert_eq!(255u8.to_i16_pcm(), 127 << 8);
        assert_eq!(0u8.to_i16_pcm(), -32768);
        assert_eq!(0u32.to_i16_pcm(), -32768);
        assert_eq!((1u32 << 31).to_i16_pcm(), 0);
        assert_eq!((u32::MAX).to_i16_pcm(), 32767);
        assert_eq!(0u64.to_i16_pcm(), -32768);
        assert_eq!((1u64 << 63).to_i16_pcm(), 0);
        assert_eq!((u64::MAX).to_i16_pcm(), 32767);

        // Signed integers: full-scale maps to full-scale.
        assert_eq!((-128i8).to_normalized_f32(), -1.0);
        assert_eq!((-128i8).to_i16_pcm(), -32768);
        assert_eq!(127i8.to_i16_pcm(), 127 << 8);
        assert_eq!((i32::MAX).to_i16_pcm(), 32767);
        assert_eq!((i32::MIN).to_i16_pcm(), -32768);
        assert!(((i32::MAX).to_normalized_f32() - 1.0).abs() < 1e-6);
        assert_eq!((i64::MAX).to_i16_pcm(), 32767);
        assert_eq!((i64::MIN).to_i16_pcm(), -32768);

        // Floats normalize/clamp (NaN -> silence, >1 saturates).
        assert_eq!(0.5f32.to_normalized_f32(), 0.5);
        assert_eq!(2.0f32.to_normalized_f32(), 1.0);
        assert_eq!((f32::NAN).to_normalized_f32(), 0.0);
        assert_eq!(0.5f64.to_i16_pcm(), 16384);
        assert_eq!((f64::NAN).to_i16_pcm(), 0);
    }

    #[test]
    fn rms_level_and_smoothing_goldens() {
        assert_eq!(rms_level_f32(&[]), 0.0);
        assert_eq!(rms_level_f32(&[0.0, 0.0]), 0.0);
        assert_eq!(rms_level_f32(&[1.0, 1.0]), 1.0);
        assert_eq!(rms_level_f32(&[0.5, -0.5]), 0.5);
        assert_eq!(rms_level_f32(&[3.0]), 1.0, "samples clamp before RMS");
        assert_eq!(rms_level_f32(&[f32::NAN]), 0.0);
        let mixed = rms_level_f32(&[1.0, 0.0]);
        assert!((mixed - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-6, "{mixed}");

        // Instant attack, 0.85/block release.
        assert_eq!(smoothed_meter_level(0.0, 0.5), 0.5);
        assert_eq!(smoothed_meter_level(0.8, 0.9), 0.9);
        let released = smoothed_meter_level(0.8, 0.1);
        assert!((released - 0.68).abs() < 1e-6, "0.8 * 0.85 = 0.68, got {released}");
        assert_eq!(smoothed_meter_level(f32::NAN, 0.25), 0.25);
        assert_eq!(smoothed_meter_level(0.5, f32::NAN), 0.425);
    }

    #[test]
    fn wav_writer_thread_writes_synthetic_pcm16() {
        // Hardware-free: feed the writer thread synthetic blocks and
        // read the file back through hound (the same reader shape the
        // track-placement probe uses).
        let path = std::env::temp_dir().join(format!(
            "openreel-cpal-writer-test-{}.wav",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        let (tx, handle) = spawn_wav_writer(path.clone(), wav_spec_pcm16(8000, 2));
        tx.send(vec![0, 1000]).expect("writer alive");
        tx.send(vec![-1000, 32767]).expect("writer alive");
        drop(tx);
        let written = handle
            .join()
            .expect("writer thread panicked")
            .expect("writer failed");
        assert_eq!(written, 4, "interleaved samples written");

        let mut reader = hound::WavReader::open(&path).expect("read back written wav");
        let spec = reader.spec();
        assert_eq!(spec.channels, 2);
        assert_eq!(spec.sample_rate, 8000);
        assert_eq!(spec.bits_per_sample, 16);
        assert_eq!(spec.sample_format, hound::SampleFormat::Int);
        assert_eq!(reader.duration(), 2, "frames = samples / channels");
        let samples: Vec<i16> = reader
            .samples::<i16>()
            .map(|sample| sample.expect("sample decodes"))
            .collect();
        assert_eq!(samples, vec![0, 1000, -1000, 32767]);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn cpal_backend_construction_and_idle_guards_without_hardware() {
        fn assert_send<T: Send>() {}
        assert_send::<CpalCaptureBackend>();

        let mut backend = CpalCaptureBackend::new();
        assert_eq!(backend.device_name, None);
        assert_eq!(backend.output_path(), None);
        assert_eq!(backend.monitor_level(), 0.0);
        assert_eq!(backend.stream_error(), None);
        assert!(!backend.is_monitoring() && !backend.is_recording());
        // Idle stop is a typed misuse error; idle cancel is a no-op.
        assert_eq!(
            backend.stop(),
            Err(VoiceoverError::InvalidTransition(
                "stop called with no active capture".to_string()
            ))
        );
        backend.cancel();
        assert_eq!(backend.monitor_level(), 0.0);

        // Stored device sanitizes like the panel prefs (trim; blank
        // and the default placeholder both mean system default).
        assert_eq!(
            CpalCaptureBackend::with_device("  USB Mic ").device_name.as_deref(),
            Some("USB Mic")
        );
        for blank in ["", "   ", DEFAULT_DEVICE_NAME] {
            assert_eq!(
                CpalCaptureBackend::with_device(blank).device_name,
                None,
                "{blank:?} means system default"
            );
        }
        backend.set_device_name(Some("  Headset "));
        assert_eq!(backend.device_name.as_deref(), Some("Headset"));
        backend.set_device_name(None);
        assert_eq!(backend.device_name, None);

        // Output path conveyance round-trips (trait carries none).
        backend.set_output_path("takes/take-1.wav");
        assert_eq!(backend.output_path(), Some(Path::new("takes/take-1.wav")));
        backend.set_output_directory("takes");
        assert_eq!(backend.output_path(), Some(Path::new("takes/take-1.wav")));

        // Object-safe through the trait object, hardware untouched.
        let mut boxed: Box<dyn CaptureBackend> =
            Box::new(CpalCaptureBackend::with_device("USB Mic"));
        assert_eq!(
            boxed.stop(),
            Err(VoiceoverError::InvalidTransition(
                "stop called with no active capture".to_string()
            ))
        );
        boxed.cancel();
    }

    #[test]
    #[ignore = "needs a microphone: manual verification only (MIGRATION 3.9.1 I+G); CI runners have no mic"]
    fn cpal_backend_hardware_smoke_manual_only() {
        // Enumeration must never panic; on runner-grade "no mic"
        // outcomes anything but a typed miss is a bug.
        let mut backend = CpalCaptureBackend::new();
        match backend.enumerate_devices() {
            Ok(_devices) => {}
            Err(
                VoiceoverError::NoDevice
                | VoiceoverError::Io(_)
                | VoiceoverError::DeviceUnavailable(_),
            ) => {}
            Err(other) => panic!("unexpected enumeration error: {other:?}"),
        }
        backend.cancel();
        assert_eq!(backend.monitor_level(), 0.0);
    }

    // --- T1208: backend probe helpers -----------------------------------
    // Host-dependent by nature (CI runners may have no microphone at
    // all), so the hardware-touching test below asserts shape only --
    // Ok carries a valid probe / Err carries a message -- mirroring the
    // typed-outcome match in `cpal_backend_hardware_smoke_manual_only`
    // above. The formatter test needs no hardware and is exact.

    #[test]
    fn backend_probe_summary_formatting_is_exact() {
        let probe = BackendProbe {
            device_name: Some("USB Mic".to_string()),
            sample_rate: 48000,
            channels: 2,
        };
        assert_eq!(
            summarize_backend_probe(&probe),
            "Default input: USB Mic (48kHz, 2ch)"
        );
        // Name is trimmed; fractional kHz rates keep their fraction.
        assert_eq!(
            summarize_backend_probe(&BackendProbe {
                device_name: Some("  USB Mic  ".to_string()),
                sample_rate: 44100,
                channels: 1,
            }),
            "Default input: USB Mic (44.1kHz, 1ch)"
        );
        // Missing/blank names fall back to the default label.
        for blank in [None, Some(String::new()), Some("   ".to_string())] {
            assert_eq!(
                summarize_backend_probe(&BackendProbe {
                    device_name: blank,
                    sample_rate: 8000,
                    channels: 1,
                }),
                "Default input: Default microphone (8kHz, 1ch)"
            );
        }
        assert_eq!(format_sample_rate_khz(48000), "48");
        assert_eq!(format_sample_rate_khz(44100), "44.1");
        assert_eq!(format_sample_rate_khz(11025), "11.025");
        assert_eq!(format_sample_rate_khz(0), "0");
    }

    #[test]
    #[ignore = "needs audio device: manual only (cpal capture thread crashes device-less CI runners; see TEST-CRASH-HUNT); CI device-less runner crash 2026-12-14 (exit 139 @15c5f24); manual run: cargo test -p openreel-native-editor -- --ignored backend_probe_helpers_never_panic_shape_only"]
    fn backend_probe_helpers_never_panic_shape_only() {
        // Shape-only, host-dependent: a runner with a mic yields the
        // Ok arm, one without yields a display-ready Err; neither may
        // panic and neither is asserted as "the" outcome. Each helper
        // re-probes independently, so no cross-call consistency (e.g.
        // `backend_wired()` vs the summary) is asserted either -- a
        // device appearing/disappearing mid-test must not flake this.
        match probe_backend() {
            Ok(probe) => {
                assert!(probe.sample_rate > 0, "Ok probe carries a real rate");
                assert!(probe.channels > 0, "Ok probe carries real channels");
                if let Some(name) = probe.device_name.as_deref() {
                    assert!(!name.trim().is_empty(), "device name is usable");
                    assert_eq!(name, name.trim(), "device name is trimmed");
                }
            }
            Err(message) => {
                assert!(!message.trim().is_empty(), "probe errors are usable");
            }
        }
        let _wired = backend_wired();
        let summary = default_device_summary();
        assert!(!summary.trim().is_empty(), "summary is never blank");
        assert!(
            summary == "No input device" || summary.starts_with("Default input: "),
            "unexpected summary shape: {summary:?}"
        );
        if let Some(rest) = summary.strip_prefix("Default input: ") {
            assert!(rest.contains("kHz, "), "summary carries a rate: {summary:?}");
            assert!(rest.ends_with("ch)"), "summary carries channels: {summary:?}");
        }
    }

    // --- T1483: library-side recording helpers ---------------------------
    // Pure parts are exact; the bogus-device start is shape-only
    // because device resolution falls back to the system default
    // silently when any mic exists (spec §4.4, `resolve_device_name`),
    // and only a mic-less host deterministically errors. The real
    // record attempt stays in the `#[ignore]`d manual smoke below,
    // mirroring `cpal_backend_hardware_smoke_manual_only`.

    #[test]
    fn sanitize_countdown_mirrors_prefs_clamp_in_f64() {
        assert_eq!(sanitize_countdown(0.0), 0.0);
        assert_eq!(sanitize_countdown(2.5), 2.5);
        assert_eq!(sanitize_countdown(5.0), MAX_PRE_ROLL_SECONDS as f64);
        assert_eq!(sanitize_countdown(99.0), MAX_PRE_ROLL_SECONDS as f64);
        assert_eq!(sanitize_countdown(1e300), MAX_PRE_ROLL_SECONDS as f64);
        assert_eq!(sanitize_countdown(-1.0), 0.0);
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(
                sanitize_countdown(bad),
                0.0,
                "non-finite {bad} -> 0 (prefs convention, not the web default)"
            );
        }
        for value in [0.0f64, 0.5, 2.5, 5.0, 99.0] {
            assert_eq!(
                sanitize_countdown(value),
                f64::from(clamp_countdown_sec(value as f32)),
                "agrees with clamp_countdown_sec for {value}"
            );
        }
    }

    #[test]
    fn recording_error_poll_and_stop_recording_idle_shape() {
        let mut backend = CpalCaptureBackend::new();
        assert_eq!(recording_error_poll(&backend), None);
        assert_eq!(recording_error_poll(&backend), backend.stream_error());

        // The poll never consumes the slot (spec §8.3): a repeated
        // poll reports the same error until `cancel()` clears it.
        *lock_mutex(&backend.stream_error_slot) = Some("device gone".to_string());
        assert_eq!(
            recording_error_poll(&backend),
            Some("device gone".to_string())
        );
        assert_eq!(
            recording_error_poll(&backend),
            Some("device gone".to_string()),
            "poll is non-consuming"
        );
        backend.cancel();
        assert_eq!(recording_error_poll(&backend), None);

        // Idle stop is the backend's typed InvalidTransition,
        // flattened to its Display string; no take is invented.
        match stop_recording(&mut backend) {
            Err(message) => assert!(
                message.contains("stop called with no active capture"),
                "idle stop message: {message:?}"
            ),
            Ok(take) => panic!("idle stop_recording must not invent a take: {take:?}"),
        }
        assert!(!backend.is_recording() && !backend.is_monitoring());
    }

    #[test]
    #[ignore = "needs audio device: manual only (cpal capture thread crashes device-less CI runners; see TEST-CRASH-HUNT)"]
    fn start_recording_bogus_device_is_shape_only_err_or_ok() {
        let directory = std::env::temp_dir().join(format!(
            "openreel-voiceover-t1483-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&directory);
        let mut backend = CpalCaptureBackend::new();
        let result = start_recording(
            &mut backend,
            Some("No Such Microphone (T1483)"),
            &directory,
            2.5,
            true,
        );
        match result {
            Ok(start) => {
                // A real mic existed, so the bogus name fell back to
                // the system default (spec §4.4): assert the carried
                // shape only, never that the bogus device was used.
                assert_eq!(start.output_directory, directory);
                assert_eq!(start.countdown_sec, 2.5);
                assert!(start.muted_while_recording);
                if let Some(used) = start.device_used.as_deref() {
                    assert!(!used.trim().is_empty(), "used device name is usable");
                    assert_eq!(used, used.trim(), "used device name is trimmed");
                }
                assert!(backend.is_recording());
                backend.cancel();
                assert!(!backend.is_recording());
            }
            Err(message) => {
                assert!(
                    !message.trim().is_empty(),
                    "start failure is a display-ready message"
                );
                assert!(!backend.is_recording());
                assert_eq!(recording_error_poll(&backend), backend.stream_error());
            }
        }
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    #[ignore = "needs a microphone: manual verification only (MIGRATION 3.9.1 I+G); CI runners have no mic"]
    fn recording_helpers_hardware_record_smoke_manual_only() {
        let directory = std::env::temp_dir().join(format!(
            "openreel-voiceover-t1483-smoke-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&directory);
        let mut backend = CpalCaptureBackend::new();
        match start_recording(&mut backend, None, &directory, 0.0, true) {
            Ok(start) => {
                assert_eq!(start.output_directory, directory);
                assert_eq!(start.countdown_sec, 0.0);
                assert!(start.muted_while_recording);
                assert!(backend.is_recording());
                std::thread::sleep(std::time::Duration::from_millis(250));
                match recording_error_poll(&backend) {
                    Some(message) => {
                        assert!(!message.trim().is_empty(), "polled error is usable")
                    }
                    None => match stop_recording(&mut backend) {
                        Ok(take) => {
                            assert!(
                                take.duration_sec > 0.0,
                                "frames-based duration is positive: {take:?}"
                            );
                            assert!(
                                Path::new(&take.path).exists(),
                                "wav was written: {}",
                                take.path
                            );
                            let _ = std::fs::remove_file(&take.path);
                        }
                        Err(message) => assert!(
                            !message.trim().is_empty(),
                            "stop error is display-ready (e.g. zero-frame): {message}"
                        ),
                    },
                }
            }
            Err(message) => assert!(
                !message.trim().is_empty(),
                "no-device manual outcome stays display-ready: {message}"
            ),
        }
        backend.cancel();
        let _ = std::fs::remove_dir_all(&directory);
    }

    // --- T1906: WAV RIFF header duration parser ---------------------------

    fn wav_push_chunk(out: &mut Vec<u8>, id: &[u8; 4], payload: &[u8]) {
        out.extend_from_slice(id);
        out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        out.extend_from_slice(payload);
        if payload.len() % 2 == 1 {
            out.push(0);
        }
    }

    fn wav_fmt_payload(sample_rate: u32, channels: u16, bits_per_sample: u16) -> Vec<u8> {
        let mut payload = vec![0u8; 16];
        payload[0..2].copy_from_slice(&1u16.to_le_bytes()); // PCM
        payload[2..4].copy_from_slice(&channels.to_le_bytes());
        payload[4..8].copy_from_slice(&sample_rate.to_le_bytes());
        let byte_rate = sample_rate * u32::from(channels) * u32::from(bits_per_sample) / 8;
        payload[8..12].copy_from_slice(&byte_rate.to_le_bytes());
        let block_align = channels * bits_per_sample / 8;
        payload[12..14].copy_from_slice(&block_align.to_le_bytes());
        payload[14..16].copy_from_slice(&bits_per_sample.to_le_bytes());
        payload
    }

    /// One `(chunk_id, payload)` pair fed to
    /// `synthetic_wav_with_chunks`.
    type WavChunkSpec = ([u8; 4], Vec<u8>);

    fn synthetic_wav_with_chunks(chunks: &[WavChunkSpec]) -> Vec<u8> {
        let mut body = Vec::from(&b"WAVE"[..]);
        for (id, payload) in chunks {
            wav_push_chunk(&mut body, id, payload);
        }
        let mut out = Vec::new();
        out.extend_from_slice(b"RIFF");
        // RIFF size = "WAVE" (4) + all subchunks; the parser does not
        // trust it, but keep the synthetic file well-formed anyway.
        out.extend_from_slice(&((body.len() + 4) as u32).to_le_bytes());
        out.extend_from_slice(&body);
        out
    }

    fn synthetic_wav(
        sample_rate: u32,
        channels: u16,
        bits_per_sample: u16,
        data_bytes: usize,
    ) -> Vec<u8> {
        synthetic_wav_with_chunks(&[
            (*b"fmt ", wav_fmt_payload(sample_rate, channels, bits_per_sample)),
            (*b"data", vec![0u8; data_bytes]),
        ])
    }

    fn assert_wav_duration_err(bytes: &[u8], needle: &str) {
        match wav_duration_sec_from_bytes(bytes) {
            Ok(duration) => {
                panic!("expected WAV error containing {needle:?}, got Ok({duration})")
            }
            Err(error) => assert!(
                error.contains(needle),
                "error {error:?} should contain {needle:?}"
            ),
        }
    }

    #[test]
    fn wav_duration_stereo_48k_16bit_math_is_exact() {
        // 48_000 frames/s * 2 channels * 16 bits / 8 = 192_000 bytes/s.
        assert_eq!(
            wav_duration_sec_from_bytes(&synthetic_wav(48_000, 2, 16, 192_000))
                .expect("one second of stereo 48k/16 takes"),
            1.0
        );
        assert_eq!(
            wav_duration_sec_from_bytes(&synthetic_wav(48_000, 2, 16, 96_000))
                .expect("half a second of stereo 48k/16 takes"),
            0.5
        );
        assert_eq!(
            wav_duration_sec_from_bytes(&synthetic_wav(48_000, 2, 16, 0))
                .expect("empty data chunk is a zero-length take"),
            0.0
        );
    }

    #[test]
    fn wav_duration_other_sample_formats() {
        // Mono 44.1k/16: 88_200 bytes/s.
        assert_eq!(
            wav_duration_sec_from_bytes(&synthetic_wav(44_100, 1, 16, 88_200))
                .expect("one second of mono 44.1k/16"),
            1.0
        );
        // Stereo 48k/24: 48_000 * 2 * 24 / 8 = 288_000 bytes/s.
        assert_eq!(
            wav_duration_sec_from_bytes(&synthetic_wav(48_000, 2, 24, 144_000))
                .expect("half a second of stereo 48k/24"),
            0.5
        );
    }

    #[test]
    fn wav_duration_skips_unknown_odd_chunks_and_long_fmt() {
        let mut long_fmt = wav_fmt_payload(48_000, 2, 16);
        long_fmt.extend_from_slice(&[0, 0]); // 18-byte fmt (extra cbSize)
        let bytes = synthetic_wav_with_chunks(&[
            (*b"JUNK", vec![1, 2, 3]), // odd payload + pad byte, before fmt
            (*b"fmt ", long_fmt),
            (*b"LIST", vec![9, 9, 9, 9, 9]), // odd payload + pad, before data
            (*b"data", vec![0u8; 192_000]),
        ]);
        assert_eq!(
            wav_duration_sec_from_bytes(&bytes).expect("chunks around fmt/data are skipped"),
            1.0
        );
    }

    #[test]
    fn wav_duration_data_chunk_before_fmt() {
        let bytes = synthetic_wav_with_chunks(&[
            (*b"data", vec![0u8; 192_000]),
            (*b"fmt ", wav_fmt_payload(48_000, 2, 16)),
        ]);
        assert_eq!(
            wav_duration_sec_from_bytes(&bytes).expect("data before fmt still parses"),
            1.0
        );
    }

    #[test]
    fn wav_duration_malformed_bytes_errors() {
        let valid = synthetic_wav(48_000, 2, 16, 192_000);

        assert_wav_duration_err(&[], "truncated");
        assert_wav_duration_err(b"RIFF", "truncated");
        assert_wav_duration_err(&valid[..11], "truncated");

        let mut not_riff = valid.clone();
        not_riff[0..4].copy_from_slice(b"RIFX");
        assert_wav_duration_err(&not_riff, "not a RIFF");

        let mut not_wave = valid.clone();
        not_wave[8..12].copy_from_slice(b"WVAE");
        assert_wav_duration_err(&not_wave, "not a WAVE");

        assert_wav_duration_err(
            &synthetic_wav_with_chunks(&[(*b"data", vec![0u8; 16])]),
            "missing fmt",
        );
        assert_wav_duration_err(
            &synthetic_wav_with_chunks(&[(*b"fmt ", wav_fmt_payload(48_000, 2, 16))]),
            "missing data",
        );

        assert_wav_duration_err(&synthetic_wav(0, 2, 16, 192_000), "zero sample rate");
        assert_wav_duration_err(&synthetic_wav(48_000, 0, 16, 192_000), "zero channels");
        assert_wav_duration_err(
            &synthetic_wav(48_000, 2, 0, 192_000),
            "zero bits per sample",
        );

        // Cut mid-data-payload: the data chunk declares more than remains.
        assert_wav_duration_err(&valid[..valid.len() - 10], "truncated");
        // fmt chunk shorter than the 16-byte PCM minimum.
        assert_wav_duration_err(
            &synthetic_wav_with_chunks(&[
                (*b"fmt ", vec![0u8; 10]),
                (*b"data", vec![0u8; 16]),
            ]),
            "fmt",
        );
        // Trailing partial chunk header after a complete fmt chunk.
        let mut partial = synthetic_wav_with_chunks(&[(*b"fmt ", wav_fmt_payload(48_000, 2, 16))]);
        partial.extend_from_slice(b"dat");
        assert_wav_duration_err(&partial, "truncated");
    }

    #[test]
    fn wav_duration_sec_reads_file_and_names_path_in_errors() {
        let path = std::env::temp_dir().join(format!(
            "openreel-voiceover-t1906-{}.wav",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);

        let bytes = synthetic_wav(48_000, 2, 16, 192_000);
        std::fs::write(&path, &bytes).expect("write synthetic take");
        let from_file = wav_duration_sec(&path);
        let from_bytes = wav_duration_sec_from_bytes(&bytes);
        let _ = std::fs::remove_file(&path);
        assert_eq!(from_file.expect("valid take file"), 1.0);
        assert_eq!(from_bytes.expect("valid synthetic wav"), 1.0);

        std::fs::write(&path, b"not a wav file at all").expect("write garbage take");
        let error = wav_duration_sec(&path).expect_err("garbage is not RIFF");
        let _ = std::fs::remove_file(&path);
        assert!(
            error.contains(&path.display().to_string()),
            "error {error:?} should name {}",
            path.display()
        );
        assert!(error.contains("not a RIFF"), "error {error:?}");

        let missing_error = wav_duration_sec(&path).expect_err("removed take cannot open");
        assert!(
            missing_error.contains(&path.display().to_string()),
            "error {missing_error:?} should name {}",
            path.display()
        );
    }

    // --- T2629: punch-in session layer (plan / refusals / playhead sync) ---

    fn punch_in_request() -> PunchInRequest {
        PunchInRequest {
            playhead_sec: 10.0,
            timeline_duration_sec: 60.0,
            playback_playing: true,
            punch_enabled: false,
            punch_in_sec: None,
            punch_out_sec: None,
            countdown_sec: 3.0,
            input_latency_sec: None,
        }
    }

    #[test]
    fn plan_punch_in_start_unpunched_and_punched_geometry() {
        // Unpunched: record at the playhead, seek pre-roll before it.
        let plan = plan_punch_in_start(&punch_in_request()).expect("valid unpunched start");
        assert!(!plan.is_punched());
        assert_eq!(
            plan.record_plan,
            RecordPlan {
                punched: false,
                record_start_sec: 10.0,
                record_end_sec: None,
                pre_roll_sec: 3.0,
                play_from_sec: 7.0,
                play_delay_sec: 0.0,
            }
        );
        assert_eq!(
            plan.punch_plan,
            PunchPlan {
                record_from_sec: 10.0,
                stop_at_sec: None,
            }
        );
        assert_eq!(
            plan.timings,
            PlanTimings {
                start_after_ms: 3000,
                auto_stop_after_ms: None,
            }
        );
        assert_eq!(plan.seek_to_sec, 7.0);
        assert_eq!(plan.play_after_delay_ms, 0);
        assert_eq!(plan.original_playhead_sec, 10.0);
        assert_eq!(plan.placement_start_sec, 10.0);

        // Punched: start/end come from the marks (the playhead is
        // only the restore point), placement shifts by capped latency.
        let request = PunchInRequest {
            punch_enabled: true,
            punch_in_sec: Some(20.0),
            punch_out_sec: Some(30.0),
            playhead_sec: 25.0,
            input_latency_sec: Some(0.25),
            ..punch_in_request()
        };
        let plan = plan_punch_in_start(&request).expect("valid punched start");
        assert!(plan.is_punched());
        assert_eq!(plan.record_plan.record_start_sec, 20.0);
        assert_eq!(plan.record_plan.record_end_sec, Some(30.0));
        assert_eq!(plan.record_plan.play_from_sec, 17.0);
        assert_eq!(plan.seek_to_sec, 17.0);
        assert_eq!(plan.original_playhead_sec, 25.0);
        assert_eq!(plan.placement_start_sec, 19.75);
        assert_eq!(
            plan.timings,
            PlanTimings {
                start_after_ms: 3000,
                auto_stop_after_ms: Some(10_000),
            }
        );

        // Punch-Out past the timeline end clamps to the end.
        let request = PunchInRequest {
            punch_enabled: true,
            punch_in_sec: Some(55.0),
            punch_out_sec: Some(90.0),
            ..punch_in_request()
        };
        let plan = plan_punch_in_start(&request).expect("out clamped to timeline end");
        assert_eq!(plan.record_plan.record_end_sec, Some(60.0));
        assert_eq!(plan.timings.auto_stop_after_ms, Some(5_000));

        // Wait-at-0: start closer to 0 than the pre-roll.
        let request = PunchInRequest {
            playhead_sec: 1.0,
            ..punch_in_request()
        };
        let plan = plan_punch_in_start(&request).expect("valid start near zero");
        assert_eq!(plan.seek_to_sec, 0.0);
        assert_eq!(plan.record_plan.play_delay_sec, 2.0);
        assert_eq!(plan.play_after_delay_ms, 2_000);
        assert_eq!(plan.timings.start_after_ms, 3_000);

        // A finite negative playhead sanitizes to 0, never refuses.
        let request = PunchInRequest {
            playhead_sec: -5.0,
            ..punch_in_request()
        };
        let plan = plan_punch_in_start(&request).expect("negative playhead sanitizes");
        assert_eq!(plan.record_plan.record_start_sec, 0.0);
        assert_eq!(plan.original_playhead_sec, 0.0);
    }

    #[test]
    fn plan_punch_in_start_refusals_are_honest_and_ordered() {
        // No timeline (incl. the unbounded sentinel) refuses first.
        for timeline in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            let request = PunchInRequest {
                timeline_duration_sec: timeline,
                playback_playing: false,
                ..punch_in_request()
            };
            assert_eq!(
                plan_punch_in_start(&request),
                Err(PunchInRefusal::NoTimeline),
                "timeline {timeline}"
            );
        }
        // Playback must be rolling (checked before the playhead).
        let request = PunchInRequest {
            playback_playing: false,
            playhead_sec: f64::NAN,
            ..punch_in_request()
        };
        assert_eq!(
            plan_punch_in_start(&request),
            Err(PunchInRefusal::PlaybackNotPlaying)
        );
        // Non-finite playhead.
        for playhead in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let request = PunchInRequest {
                playhead_sec: playhead,
                ..punch_in_request()
            };
            assert_eq!(
                plan_punch_in_start(&request),
                Err(PunchInRefusal::InvalidPlayhead),
                "playhead {playhead}"
            );
        }
        // At/past the timeline end; just inside is fine.
        let request = PunchInRequest {
            playhead_sec: 60.0,
            ..punch_in_request()
        };
        assert_eq!(
            plan_punch_in_start(&request),
            Err(PunchInRefusal::PlayheadBeyondTimeline)
        );
        let request = PunchInRequest {
            playhead_sec: 59.9,
            ..punch_in_request()
        };
        assert!(plan_punch_in_start(&request).is_ok());
        // Explicit punch with missing/invalid/too-short marks refuses
        // instead of silently falling back to an unpunched take.
        for (mark_in, mark_out) in [
            (None, None),
            (Some(20.0), None),
            (None, Some(30.0)),
            (Some(30.0), Some(20.0)),
            (Some(20.0), Some(20.04)),
            (Some(f64::NAN), Some(30.0)),
            (Some(20.0), Some(f64::INFINITY)),
            // Valid raw range, but clamped by the timeline end to
            // 0.01s -- below MIN_PUNCH_SECONDS.
            (Some(59.99), Some(70.0)),
        ] {
            let request = PunchInRequest {
                punch_enabled: true,
                punch_in_sec: mark_in,
                punch_out_sec: mark_out,
                ..punch_in_request()
            };
            assert_eq!(
                plan_punch_in_start(&request),
                Err(PunchInRefusal::InvalidPunchRange),
                "marks {mark_in:?}..{mark_out:?}"
            );
        }
        // A playhead already past punch-Out (inside the timeline) is
        // NOT a refusal: the plan seeks back and replays into it.
        let request = PunchInRequest {
            punch_enabled: true,
            punch_in_sec: Some(20.0),
            punch_out_sec: Some(30.0),
            playhead_sec: 45.0,
            ..punch_in_request()
        };
        let plan = plan_punch_in_start(&request).expect("seek-back replay is allowed");
        assert_eq!(plan.original_playhead_sec, 45.0);
        assert_eq!(plan.record_plan.record_start_sec, 20.0);

        // Refusals carry their message into the typed error.
        let error = PunchInRefusal::NoTimeline.to_error();
        assert!(matches!(error, VoiceoverError::InvalidTransition(_)));
        assert_eq!(error.code(), "invalid-transition");
        assert!(error.to_string().contains("needs a timeline"), "{error}");
        assert_eq!(
            PunchInRefusal::PlaybackStopped.message(),
            "Punch-in recording stopped because playback is no longer playing"
        );
    }

    #[test]
    fn punch_in_playhead_action_transitions_and_refusals() {
        let plan = PunchPlan {
            record_from_sec: 10.0,
            stop_at_sec: Some(20.0),
        };
        let countdown = VoiceoverState::Countdown {
            remaining_sec: 2.0,
            plan: plan.clone(),
        };
        let at = |state: &VoiceoverState,
                  plan: Option<&PunchPlan>,
                  playhead: f64,
                  playing: bool,
                  timeline: f64| {
            punch_in_playhead_action(state, plan, playhead, playing, timeline)
        };
        // Countdown: wait, begin at In, auto-stop on the jump over Out.
        assert_eq!(
            at(&countdown, Some(&plan), 5.0, true, 60.0),
            PunchInPlayheadAction::WaitForPunchIn
        );
        assert_eq!(
            at(&countdown, Some(&plan), 10.0, true, 60.0),
            PunchInPlayheadAction::BeginRecording
        );
        assert_eq!(
            at(&countdown, Some(&plan), 15.0, true, 60.0),
            PunchInPlayheadAction::BeginRecording
        );
        assert_eq!(
            at(&countdown, Some(&plan), 20.0, true, 60.0),
            PunchInPlayheadAction::AutoStop
        );
        // The embedded Countdown plan is used when no plan is passed.
        assert_eq!(
            at(&countdown, None, 9.5, true, 60.0),
            PunchInPlayheadAction::WaitForPunchIn
        );
        assert_eq!(
            at(&countdown, None, 10.0, true, 60.0),
            PunchInPlayheadAction::BeginRecording
        );
        // Recording: keep inside, auto-stop at Out / at the timeline end.
        assert_eq!(
            at(&recording(3.0), Some(&plan), 15.0, true, 60.0),
            PunchInPlayheadAction::KeepRecording
        );
        assert_eq!(
            at(&recording(3.0), Some(&plan), 20.0, true, 60.0),
            PunchInPlayheadAction::AutoStop
        );
        assert!(PunchInPlayheadAction::AutoStop.is_auto_stop());
        assert!(!PunchInPlayheadAction::KeepRecording.is_auto_stop());
        // Unpunched recording (no plan): keep until the timeline end.
        assert_eq!(
            at(&recording(3.0), None, 59.0, true, 60.0),
            PunchInPlayheadAction::KeepRecording
        );
        assert_eq!(
            at(&recording(3.0), None, 60.0, true, 60.0),
            PunchInPlayheadAction::AutoStop
        );
        // Mid-take refusals, checked before auto-stop.
        assert_eq!(
            at(&recording(3.0), Some(&plan), 15.0, false, 60.0),
            PunchInPlayheadAction::Refused(PunchInRefusal::PlaybackStopped)
        );
        assert_eq!(
            at(&countdown, Some(&plan), 15.0, false, 60.0),
            PunchInPlayheadAction::Refused(PunchInRefusal::PlaybackStopped)
        );
        assert_eq!(
            at(&recording(3.0), Some(&plan), 25.0, false, 60.0),
            PunchInPlayheadAction::Refused(PunchInRefusal::PlaybackStopped),
            "paused past punch-Out refuses rather than auto-saving"
        );
        assert_eq!(
            PunchInPlayheadAction::Refused(PunchInRefusal::PlaybackStopped).refusal(),
            Some(PunchInRefusal::PlaybackStopped)
        );
        assert_eq!(PunchInPlayheadAction::AutoStop.refusal(), None);
        assert_eq!(
            at(&recording(3.0), Some(&plan), f64::NAN, true, 60.0),
            PunchInPlayheadAction::Refused(PunchInRefusal::InvalidPlayhead)
        );
        assert_eq!(
            at(&recording(3.0), Some(&plan), 15.0, true, 0.0),
            PunchInPlayheadAction::Refused(PunchInRefusal::NoTimeline)
        );
        // A finite negative playhead sanitizes to 0 (still waiting).
        assert_eq!(
            at(&countdown, Some(&plan), -3.0, true, 60.0),
            PunchInPlayheadAction::WaitForPunchIn
        );
        // Non-syncing states are NoOp in every transport state.
        for state in [
            VoiceoverState::Idle,
            VoiceoverState::Monitoring,
            VoiceoverState::Saving {
                path: PathBuf::from("take.wav"),
                duration_sec: 1.0,
            },
            recorded("take.wav", 1.0),
            error("boom"),
        ] {
            assert_eq!(
                at(&state, Some(&plan), f64::NAN, false, 0.0),
                PunchInPlayheadAction::NoOp,
                "state {state:?}"
            );
        }
    }

    #[test]
    fn try_begin_punch_in_drives_countdown_recording_stopped_lifecycle() {
        let mut panel = VoiceoverPanelState {
            playhead_sec: 8.0,
            timeline_duration_sec: 60.0,
            punch_in_sec: Some(10.0),
            punch_out_sec: Some(12.0),
            ..VoiceoverPanelState::default()
        };
        panel.set_countdown_sec(2.0);
        let request = PunchInRequest::from_panel(&panel, true, true, None);
        assert_eq!(request.countdown_sec, 2.0);
        assert_eq!(request.punch_in_sec, Some(10.0));

        // Idle -> Countdown (count-in), plan synced everywhere.
        let plan = panel.try_begin_punch_in(&request).expect("valid punch-in");
        assert!(plan.is_punched());
        assert_eq!(plan.seek_to_sec, 8.0);
        assert_eq!(plan.original_playhead_sec, 8.0);
        assert_eq!(plan.placement_start_sec, 10.0);
        assert_eq!(
            plan.timings,
            PlanTimings {
                start_after_ms: 2000,
                auto_stop_after_ms: Some(2_000),
            }
        );
        assert_eq!(
            panel.state,
            VoiceoverState::Countdown {
                remaining_sec: 2.0,
                plan: PunchPlan {
                    record_from_sec: 10.0,
                    stop_at_sec: Some(12.0),
                },
            }
        );
        assert_eq!(panel.punch, PunchSettings::new(true, 10.0, 12.0));
        // The tracker plan was installed: baseline, then the In edge.
        assert_eq!(panel.observe_playhead(9.0), None);
        assert_eq!(
            panel.observe_playhead(10.0),
            Some(PunchCrossing::EnteredPunch)
        );

        // Idle->countin sync waits for the punch; Tick expires the
        // count-in into Recording exactly as before.
        assert_eq!(
            panel.sync_punch_in_playhead(9.5, true, 60.0),
            PunchInPlayheadAction::WaitForPunchIn
        );
        panel.tick(2.0, &|_| 0.5);
        assert_eq!(panel.state, recording(0.0));

        // Recording sync: keep inside the punch, auto-stop at Out.
        assert_eq!(
            panel.sync_punch_in_playhead(11.0, true, 60.0),
            PunchInPlayheadAction::KeepRecording
        );
        let action = panel.sync_punch_in_playhead(12.0, true, 60.0);
        assert_eq!(action, PunchInPlayheadAction::AutoStop);
        assert!(action.is_auto_stop());
        // The sync itself never drives the lifecycle: the app stops.
        assert_eq!(panel.state, recording(0.0));

        // Stopped -> Saving -> Recorded via the existing two-step
        // path, after which syncs are NoOp even with the transport off.
        panel.begin_saving("take.wav", 2.0);
        assert!(panel.state.is_saving());
        panel.finish_saving();
        assert!(panel.state.is_recorded());
        assert_eq!(
            panel.sync_punch_in_playhead(12.0, false, 0.0),
            PunchInPlayheadAction::NoOp
        );

        // Zero pre-roll: straight into Recording, from Monitoring too.
        let mut panel = VoiceoverPanelState {
            state: VoiceoverState::Monitoring,
            ..VoiceoverPanelState::default()
        };
        let request = PunchInRequest {
            countdown_sec: 0.0,
            ..punch_in_request()
        };
        let plan = panel.try_begin_punch_in(&request).expect("zero count-in");
        assert_eq!(plan.timings.start_after_ms, 0);
        assert_eq!(panel.state, recording(0.0));
    }

    #[test]
    fn try_begin_punch_in_refusals_mutate_nothing() {
        // Each refusal returns the typed error and leaves the whole
        // panel (state, punch settings, marks, tracker) untouched.
        let not_playing = PunchInRequest {
            playback_playing: false,
            ..punch_in_request()
        };
        let no_timeline = PunchInRequest {
            timeline_duration_sec: 0.0,
            ..punch_in_request()
        };
        let bad_punch = PunchInRequest {
            punch_enabled: true,
            ..punch_in_request()
        };
        for (request, refusal) in [
            (not_playing, PunchInRefusal::PlaybackNotPlaying),
            (no_timeline, PunchInRefusal::NoTimeline),
            (bad_punch, PunchInRefusal::InvalidPunchRange),
        ] {
            let mut panel = VoiceoverPanelState {
                playhead_sec: 10.0,
                timeline_duration_sec: 60.0,
                punch_in_sec: Some(20.0),
                punch_out_sec: Some(30.0),
                ..VoiceoverPanelState::default()
            };
            let before = panel.clone();
            let error = panel
                .try_begin_punch_in(&request)
                .expect_err("refused start must error");
            assert_eq!(error, refusal.to_error(), "request {request:?}");
            assert_eq!(panel, before, "refusal must not mutate the panel");
        }
        // Busy panels refuse with AlreadyInProgress, also untouched.
        for busy_state in [
            VoiceoverState::Countdown {
                remaining_sec: 1.0,
                plan: PunchPlan::default(),
            },
            recording(1.0),
            VoiceoverState::Saving {
                path: PathBuf::from("take.wav"),
                duration_sec: 1.0,
            },
        ] {
            let mut panel = VoiceoverPanelState {
                state: busy_state,
                ..VoiceoverPanelState::default()
            };
            let before = panel.clone();
            let error = panel
                .try_begin_punch_in(&punch_in_request())
                .expect_err("busy panel must refuse");
            assert_eq!(error, PunchInRefusal::AlreadyInProgress.to_error());
            assert_eq!(panel, before);
        }
    }

    #[test]
    fn enumerate_input_devices_wrapper_is_shape_only_without_hardware() {
        // cpal is already this module's backend dependency; the
        // wrapper opens no stream. On a host with devices every name
        // is usable/trimmed; headless, a typed Err is the honest
        // shape (mirrors the backend-probe tests above).
        match enumerate_input_devices() {
            Ok(devices) => {
                for device in &devices {
                    assert!(!device.name.trim().is_empty());
                    assert_eq!(device.name, device.name.trim());
                }
            }
            Err(_) => {}
        }
    }
}
