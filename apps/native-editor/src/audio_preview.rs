//! Preview audio sink (T1480, P0 of `ci-logs/PREVIEW-AUDIO-DESIGN.md`):
//! a cpal output stream slaved to the canonical transport, fed by one
//! decoded 48 kHz stereo WAV streamed from disk through a bounded ring.
//!
//! Honesty notes the integrator must keep visible:
//!
//! - **Pitch follows shuttle rate.** The callback resamples by fractional
//!   step (linear interpolation), so 2x is an octave up and 0.5x an octave
//!   down -- exactly the web player's plain `playbackRate` path. There is
//!   no pitch-preserving stretch in preview.
//! - **Reverse shuttle is silent.** The ring is a forward stream; a
//!   negative rate latches the gate off and [`AudioPreviewHandle::status_text`]
//!   reports `Audio: reverse shuttle silent` instead of playing garbage.
//! - **Stream routing (T2009).** Enumeration and name-resolution
//!   helpers ([`enumerate_output_devices`] /
//!   [`resolve_output_device_name`]) exist (MIGRATION 3.9.5, T1711),
//!   as do the device-object lookups [`find_output_device_by_name`] /
//!   [`default_output_device_or_err`] (T1861). The `*_with_device`
//!   loads thread an optional device name through the engine command
//!   channel; the stream builder resolves it via
//!   [`resolve_preview_device`] and builds on that device, while
//!   `None`/blank keeps the default-device probe unchanged. An
//!   unknown named device surfaces as a `StreamError` event (the
//!   source stays loaded). Persisting the selection remains the
//!   caller's job.
//! - **Audio failure never affects video.** Every failure is a typed
//!   [`AudioPreviewError`] return or a [`PreviewAudioEvent`]; the worst
//!   case is labelled silence (the pre-existing behaviour).
//! - **P0 is single-source.** [`AudioPreviewHandle::load_source`] decodes
//!   one source file whole to a temp WAV (48 kHz stereo `pcm_s16le` via
//!   `editor_core::decode_args::build_audio_wav_args`), so the WAV is in
//!   *source* time: the caller translates timeline playhead to source
//!   time (clip in-point/offset/speed) before `seek`. P1 (programme
//!   mixdown) removes that translation.
//!
//! Thread topology (mirroring the voiceover capture pattern --
//! `cpal::Stream` is `!Send + !Sync`, so it lives on one thread):
//!
//! ```text
//! UI thread                engine thread              reader thread (per load)
//! AudioPreviewHandle --Cmd--> owns cpal::Stream  --spawns--> hound::WavReader
//!   shared atomics  <--Arc--   builds stream on first
//!   drain_events()             load, serves commands
//!                              ring: Arc<RingShared> <-- gen-tagged blocks
//!                              callback (cpal thread): pull+interp+gain+meter
//! ```
//!
//! The callback does no I/O: it locks the ring briefly, renders the
//! block by fractional-step interpolation, multiplies the live volume,
//! converts to the device sample type, and advances the position
//! atomics. It also accumulates post-gain block peak/RMS stats
//! (T2841/A1 meter tap, [`PeakRmsMeter`]) in block-local scalars and
//! publishes them once per block — no allocation, no extra lock inside
//! the ring hold — for UI polls to consume and clear via
//! `AudioPreviewHandle::take_preview_meter_snapshot`. A second tap
//! (T2854/A2 loudness, [`LoudnessSubblockAccumulator`]) runs closure-local
//! K-weighting filters in the callback and publishes completed 100 ms
//! `(sum_l, sum_r, frames)` energies to a bounded mailbox for
//! `AudioPreviewHandle::take_loudness_subblocks` — it never calls
//! `LoudnessMeter::push_block` in the callback (no Vec growth realtime).
//! Pause is a **software gate** (the callback writes silence
//! and does not advance); the stream itself is `pause()`d best-effort
//! only on stop/unload/shutdown. Rate and volume bypass the command
//! channel as atomic stores so they change glitch-free mid-block.
//! `seek`/`stop` carry a reply so the caller's `position_sec()` is
//! already authoritative when they return; `play` replies with the
//! typed result. Those waits are bounded by [`REPLY_TIMEOUT`] (audit
//! F-03): on timeout `play` returns a typed error and `seek`/`stop`
//! record an `EngineError` event instead of freezing the UI thread
//! behind queued engine work (the queued command still applies when
//! the engine reaches it). `load_source`/`load_wav` are fire-and-forget: the
//! outcome arrives as a [`PreviewAudioEvent`] (`Loaded` /
//! `EngineError` / `StreamError`), and commands queued after them on
//! the engine channel still run in order -- so `play()` right after
//! `load_wav` works, while `seek()` delegates to the already-loaded
//! duration, so call it after the `Loaded` event.
//!
//! The engine thread spawns lazily on first use (voiceover pattern),
//! which is why [`AudioPreviewHandle::new`] is infallible;
//! [`AudioPreviewHandle::try_new`] eagerly spawns it and returns the
//! `Spawn` error instead. All three worker threads wrap their mains in
//! `catch_unwind` and are spawned via `thread::Builder` (named) so a
//! panic or spawn refusal degrades to an event, never a process abort.
//! The cpal data callback is contained the same way (audit F-04,
//! `guarded_render`): a render panic fills silence, latches one
//! `StreamError` in the shared error slot for the engine to report,
//! and suppresses further renders until the stream is rebuilt.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

use crate::loudness_meter::{
    k_weighting_coefficients, BiquadCoefficients, DEFAULT_SAMPLE_RATE_HZ, STEREO_WEIGHTS,
    SUBBLOCK_SEC,
};
use crate::voiceover::{f32_to_i16_pcm, normalize_f32_sample};

/// Sample rate every decoded preview temp targets (design section 5).
pub const PREVIEW_SAMPLE_RATE_HZ: u32 = 48_000;
/// Channel count every decoded preview temp targets.
pub const PREVIEW_CHANNELS: u16 = 2;
/// Ring length in seconds at the WAV sample rate (design section 4.2).
pub const PREVIEW_RING_DURATION_SEC: f64 = 2.0;
/// Ring capacity at [`PREVIEW_SAMPLE_RATE_HZ`]: 96,000 frames = 2 s.
pub const RING_CAPACITY_FRAMES: usize = 96_000;
/// Seek/jump tolerance in seconds, mirroring the pump seek detector cap.
pub const SEEK_CLOCK_TOLERANCE_SEC: f64 = 0.25;
/// Fastest forward preview rate (mirrors `transport::MAX_SHUTTLE_RATE`
/// without coupling this module to the transport clamp).
pub const MAX_PREVIEW_RATE: f64 = 4.0;

/// Frames the reader thread pushes per block (reader-side pacing unit;
/// the ring refuses pushes beyond its capacity, never overwrites).
const READER_BLOCK_FRAMES: usize = 1_024;

/// Bound on UI-thread waits for an engine reply (`play`/`seek`/`stop`/
/// `Drop`, audit F-03). The engine is a single FIFO thread, so an
/// unbounded `recv()` could freeze the UI frame behind a queued load
/// or device probe; on timeout `play` returns a typed error naming
/// the timeout, `seek`/`stop` record an `EngineError` event, and
/// `Drop` detaches the engine thread instead of joining forever.
pub const REPLY_TIMEOUT: Duration = Duration::from_secs(2);

/// Lock a mutex, recovering the inner value if a previous holder
/// panicked (poison must never panic the audio paths; voiceover idiom).
fn lock_mutex<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Map a failed bounded engine-reply wait (audit F-03) to its message:
/// timeouts name the timeout and bound, disconnects keep the
/// pre-existing "stopped unexpectedly" wording.
fn engine_reply_failure(op: &str, err: &mpsc::RecvTimeoutError) -> String {
    match err {
        mpsc::RecvTimeoutError::Timeout => format!(
            "preview audio engine timed out waiting for {op} reply after {}s",
            REPLY_TIMEOUT.as_secs()
        ),
        mpsc::RecvTimeoutError::Disconnected => format!(
            "preview audio engine stopped unexpectedly while waiting for {op} reply"
        ),
    }
}

/// Clamp `sec` into `[0.0, duration]` (upper bound only when
/// `duration` is finite and > 0, i.e. known). NaN / -inf become `0.0`;
/// +inf becomes the duration (or `0.0` when unknown).
pub fn clamp_position_sec(sec: f64, duration_sec: f64) -> f64 {
    let duration = if duration_sec.is_finite() && duration_sec > 0.0 {
        duration_sec
    } else {
        0.0
    };
    let clamped = if sec.is_nan() || sec == f64::NEG_INFINITY {
        0.0
    } else if sec == f64::INFINITY {
        duration
    } else {
        sec.max(0.0)
    };
    if duration > 0.0 {
        clamped.min(duration)
    } else {
        clamped
    }
}

/// Sanitize a preview shuttle rate (design section 4.6): non-finite,
/// zero, and negative (reverse shuttle) all gate audio off (`0.0`,
/// the paused special case); positive rates clamp to
/// [`MAX_PREVIEW_RATE`]. A NaN rate must never reach the callback step.
pub fn clamp_rate_preview(rate: f64) -> f64 {
    if !rate.is_finite() || rate <= 0.0 {
        0.0
    } else {
        rate.min(MAX_PREVIEW_RATE)
    }
}

/// Design-sketch name for [`clamp_rate_preview`]; identical semantics.
pub fn sanitize_rate(rate: f64) -> f64 {
    clamp_rate_preview(rate)
}

/// Sanitize a live master/preview gain (design section 4.7, fail-silent
/// table): finite clamps to `0.0..=4.0`, NaN and negative become `0.0`,
/// +inf becomes `4.0`. Deliberately not the mixer fader's
/// non-finite-to-unity rule: a NaN gain must never reach samples.
pub fn sanitize_volume(linear: f32) -> f32 {
    if linear.is_nan() {
        0.0
    } else if linear == f32::INFINITY {
        4.0
    } else {
        linear.clamp(0.0, 4.0)
    }
}

/// Display label for a volume already expressed in decibels, formatted
/// with one decimal place (`"{:.1} dB"`, e.g. `"-6.0 dB"`).
///
/// Sanitization follows this file's clamp helpers (cf.
/// [`clamp_rate_preview`] / [`clamp_position_sec`], which replace a NaN
/// input with the numeric `0.0` rather than propagating it) and the
/// mixer fader's non-finite-to-unity rule noted on [`sanitize_volume`],
/// applied in the dB domain:
///
/// - **NaN -> `"0.0 dB"`**: the NaN is replaced by numeric `0.0` (unity
///   gain) before formatting; a NaN label must never be shown.
/// - **`-0.0` -> `"0.0 dB"`**: negative zero is normalized to positive
///   `0.0`. The same normalization covers any finite value that would
///   render as `"-0.0"` at one decimal place (e.g. `-0.04`), so a label
///   never shows a signed zero.
/// - **Infinities are preserved, not sanitized to a number**: `-inf`
///   renders as `"-inf dB"` -- the silence label, matching
///   [`volume_linear_label`] of a `0.0` gain, whose dB value is
///   `-inf` -- and `+inf` renders as `"inf dB"`. There is no dB-domain
///   clamp in this file to sanitize them against.
/// - **Finite values are formatted unclamped** at one decimal place;
///   this helper imposes no dB range of its own.
pub fn volume_db_label(volume_db: f32) -> String {
    let db = if volume_db.is_nan() { 0.0 } else { volume_db };
    let db = if db.is_finite() && format!("{db:.1}") == "-0.0" {
        0.0
    } else {
        db
    };
    format!("{db:.1} dB")
}

/// Display label for a linear volume gain, converted to decibels first
/// and then formatted by [`volume_db_label`].
///
/// There is no `db_to_linear` / `linear_to_db` helper in this file, so
/// the conversion is local: amplitude gain in dB is
/// `20.0 * linear.log10()` (20, not 10 -- this is an amplitude factor,
/// not a power ratio). The gain is sanitized with [`sanitize_volume`]
/// first (finite clamps to `0.0..=4.0`, NaN and negative become `0.0`,
/// `+inf` becomes `4.0`), so the conversion only ever sees
/// `0.0..=4.0`.
///
/// Edge decisions, pinned by tests:
///
/// - **Silence is `"-inf dB"`**: a sanitized `0.0` gain gives
///   `log10(0.0) = -inf`, which [`volume_db_label`] preserves. Silence
///   is never shown as `0.0 dB` (unity) -- so a linear `NaN`, which
///   [`sanitize_volume`] fails silent to `0.0` ("a NaN gain must never
///   reach samples"), labels as `"-inf dB"` here, unlike a direct
///   [`volume_db_label`] NaN (see its docs for the dB-domain rule).
/// - Unity (`1.0`) is `"0.0 dB"`; `0.5` is `"-6.0 dB"`; the sanitized
///   maximum (`4.0`, also reached from `+inf`) is `"12.0 dB"`.
pub fn volume_linear_label(linear: f32) -> String {
    let db = 20.0 * sanitize_volume(linear).log10();
    volume_db_label(db)
}

/// Ring capacity in frames for a WAV at `sample_rate`: exactly
/// [`PREVIEW_RING_DURATION_SEC`] (2 s) of frames. A zero rate sanitizes
/// to the preview target rate, so `ring_capacity_frames(0)` is
/// [`RING_CAPACITY_FRAMES`].
pub fn ring_capacity_frames(sample_rate: u32) -> usize {
    let rate = if sample_rate == 0 {
        PREVIEW_SAMPLE_RATE_HZ
    } else {
        sample_rate
    };
    (rate as usize).saturating_mul(2)
}

/// Absolute WAV frame for a seek to `sec`: seconds sanitized (negative /
/// NaN -> 0, +inf -> end), converted with rounding, clamped into
/// `0..=total_frames`. A zero sample rate yields frame 0.
pub fn seek_target_frame(sec: f64, sample_rate: u32, total_frames: u64) -> u64 {
    if sample_rate == 0 || total_frames == 0 {
        return 0;
    }
    let t = if sec.is_nan() || sec == f64::NEG_INFINITY {
        0.0
    } else if sec == f64::INFINITY {
        total_frames as f64
    } else {
        sec.max(0.0)
    };
    let frame = (t * sample_rate as f64).round();
    (frame as u64).min(total_frames)
}

/// Source frames advanced per output frame (design section 4.6):
/// `sanitized_rate * wav_rate / device_rate`. This one formula both
/// applies the shuttle rate (pitch follows it) and rate-converts the
/// WAV to the device rate. Gated rates (zero/negative/non-finite) and
/// zero rates yield `0.0` (silence).
pub fn output_step(rate: f64, wav_rate: u32, device_rate: u32) -> f64 {
    let rate = clamp_rate_preview(rate);
    if rate == 0.0 || wav_rate == 0 || device_rate == 0 {
        0.0
    } else {
        rate * (wav_rate as f64 / device_rate as f64)
    }
}

/// Advance a position (seconds) by `frames_consumed` output frames at
/// the sanitized `rate`, clamped into `0..=duration` when the duration
/// is known (finite, > 0). The nominal-rate transport helper: it has
/// no sample-rate parameters, so it assumes both sides run at
/// [`PREVIEW_SAMPLE_RATE_HZ`] -- the callback itself uses the exact
/// fractional frame position via [`output_step`]. Gated rates and a
/// zero frame count return the sanitized position unchanged.
pub fn advance_position(
    pos_sec: f64,
    frames_consumed: u64,
    rate: f64,
    duration_sec: f64,
) -> f64 {
    let pos = clamp_position_sec(pos_sec, duration_sec);
    let rate = clamp_rate_preview(rate);
    if rate == 0.0 || frames_consumed == 0 {
        return pos;
    }
    let delta = frames_consumed as f64 * rate / PREVIEW_SAMPLE_RATE_HZ as f64;
    clamp_position_sec(pos + delta, duration_sec)
}

/// Linearly interpolate an interleaved stereo chunk at fractional
/// frame `pos_frames`. The position clamps into the chunk (past the
/// last frame returns the last frame; negative returns the first);
/// an empty chunk or a non-finite position returns silence. A trailing
/// unpaired sample (odd slice length) is ignored.
pub fn interpolate_at(interleaved_stereo: &[f32], pos_frames: f64) -> (f32, f32) {
    let frames = interleaved_stereo.len() / 2;
    if frames == 0 || !pos_frames.is_finite() {
        return (0.0, 0.0);
    }
    let pos = pos_frames.clamp(0.0, (frames - 1) as f64);
    let base = pos.floor() as usize;
    let frac = (pos - base as f64) as f32;
    let next = (base + 1).min(frames - 1);
    let a = (interleaved_stereo[base * 2], interleaved_stereo[base * 2 + 1]);
    let b = (interleaved_stereo[next * 2], interleaved_stereo[next * 2 + 1]);
    (
        a.0 + (b.0 - a.0) * frac,
        a.1 + (b.1 - a.1) * frac,
    )
}

/// Map one rendered stereo frame onto one device channel: mono devices
/// get the `(L + R) / 2` downmix, stereo devices get L/R, extra
/// channels duplicate L (only the first two are specified by design),
/// and a zero channel count is silence.
pub fn map_stereo_to_channel(frame: (f32, f32), channels: u16, channel_index: u16) -> f32 {
    let (left, right) = frame;
    if channels == 0 {
        0.0
    } else if channels == 1 {
        (left + right) * 0.5
    } else {
        match channel_index {
            0 => left,
            1 => right,
            _ => left,
        }
    }
}

// ---------------------------------------------------------------------------
// Fade gains (T1802): pure linear fade-in/fade-out gain helpers. These
// compute gains only; applying them to samples (and any transport/clip
// plumbing that supplies the window times) is the caller's job.
// ---------------------------------------------------------------------------

/// Gain factor of one fade-in window at `time_sec` (valid windows only;
/// see [`fade_gain_at`] for what "valid" means).
fn fade_in_factor(time_sec: f64, start: f64, dur: f64) -> f32 {
    if time_sec < start {
        0.0
    } else if dur > 0.0 && time_sec < start + dur {
        ((time_sec - start) / dur).clamp(0.0, 1.0) as f32
    } else {
        // At/after the window end -- or, for a finite `dur <= 0`, at/after
        // the instant step at `start`.
        1.0
    }
}

/// Gain factor of one fade-out window at `time_sec` (valid windows only;
/// see [`fade_gain_at`] for what "valid" means).
fn fade_out_factor(time_sec: f64, start: f64, dur: f64) -> f32 {
    if time_sec < start {
        1.0
    } else if dur > 0.0 && time_sec < start + dur {
        (1.0 - (time_sec - start) / dur).clamp(0.0, 1.0) as f32
    } else {
        // At/after the window end -- or, for a finite `dur <= 0`, at/after
        // the instant step at `start`.
        0.0
    }
}

/// Combined linear fade gain at `time_sec` for a fade-in window
/// (`fade_in_start`/`fade_in_dur`) and a fade-out window
/// (`fade_out_start`/`fade_out_dur`), each in seconds. Pure.
///
/// A window is *valid* iff both its start and its duration are finite.
/// For a valid window with a finite-positive duration:
///
/// - fade-in ramps linearly `0 -> 1` over
///   `[fade_in_start, fade_in_start + fade_in_dur)`: it is `0` before
///   the start (including exactly at the start) and `1` at/after the
///   end;
/// - fade-out ramps linearly `1 -> 0` over
///   `[fade_out_start, fade_out_start + fade_out_dur)`: it is `1`
///   before the start (including exactly at the start) and `0`
///   at/after the end.
///
/// With both windows valid and non-overlapping the gain is therefore
/// `0` before the fade-in, `1` between windows, and `0` after the
/// fade-out. Overlapping windows **multiply**: the result is
/// `fade_in_factor * fade_out_factor` (e.g. both at `0.75` gives
/// `0.5625`, not `0.75`), clamped into `0.0..=1.0`.
///
/// Edge rules, by window:
///
/// - **Finite duration `<= 0` (zero or negative) is an instant step at
///   the window start**, with no ramp interval: fade-in is `0` for
///   `time_sec < fade_in_start` and `1` for `time_sec >= fade_in_start`;
///   fade-out is `1` for `time_sec < fade_out_start` and `0` for
///   `time_sec >= fade_out_start`. (For a negative duration the nominal
///   end `start + dur` is ignored; the step is still at `start`.)
/// - **A non-finite start or duration makes the whole window absent**
///   (its factor is `1.0`, gain unaffected) -- this is the exception to
///   the instant-step rule above, so a non-finite duration is *not* a
///   step. Pass a non-finite start and/or duration (NaN by convention)
///   to disable a window.
///
/// Non-finite `time_sec`: NaN yields `0.0` when at least one valid
/// window exists and `1.0` (unaffected) when neither window is valid;
/// `+inf`/`-inf` follow the ordinary comparisons (after every window /
/// before every window respectively).
pub fn fade_gain_at(
    time_sec: f64,
    fade_in_start: f64,
    fade_in_dur: f64,
    fade_out_start: f64,
    fade_out_dur: f64,
) -> f32 {
    let fade_in_valid = fade_in_start.is_finite() && fade_in_dur.is_finite();
    let fade_out_valid = fade_out_start.is_finite() && fade_out_dur.is_finite();
    if time_sec.is_nan() {
        return if fade_in_valid || fade_out_valid {
            0.0
        } else {
            1.0
        };
    }
    let gain_in = if fade_in_valid {
        fade_in_factor(time_sec, fade_in_start, fade_in_dur)
    } else {
        1.0
    };
    let gain_out = if fade_out_valid {
        fade_out_factor(time_sec, fade_out_start, fade_out_dur)
    } else {
        1.0
    };
    (gain_in * gain_out).clamp(0.0, 1.0)
}

/// Per-sample fade gains for a block of `count` samples whose first
/// sample sits at `start_sec`, advancing `1 / sample_rate` seconds per
/// sample: sample `i` uses [`fade_gain_at`] at
/// `start_sec + i as f64 / sample_rate as f64` with the given windows
/// (same semantics and edge rules as [`fade_gain_at`]). Pure.
///
/// A zero `sample_rate` cannot place samples in time, so it yields
/// `vec![1.0; count]` (unity gains) regardless of the windows or of
/// `start_sec` -- documented precedence: the rate check comes first.
/// `count == 0` always yields an empty vec. A non-finite `start_sec`
/// propagates through the per-sample times exactly as documented for
/// [`fade_gain_at`]'s `time_sec`.
pub fn fade_gains_for_block(
    start_sec: f64,
    sample_rate: u32,
    count: usize,
    fade_in_start: f64,
    fade_in_dur: f64,
    fade_out_start: f64,
    fade_out_dur: f64,
) -> Vec<f32> {
    if sample_rate == 0 {
        return vec![1.0; count];
    }
    (0..count)
        .map(|i| {
            fade_gain_at(
                start_sec + i as f64 / sample_rate as f64,
                fade_in_start,
                fade_in_dur,
                fade_out_start,
                fade_out_dur,
            )
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Typed errors + events
// ---------------------------------------------------------------------------

fn error_message<'a>(message: &'a str, fallback: &'a str) -> &'a str {
    if message.trim().is_empty() {
        fallback
    } else {
        message
    }
}

/// Typed preview-audio failure (design section 5). `play` returns these
/// directly; load/decode/device failures also travel as
/// [`PreviewAudioEvent`]s because they happen on worker threads.
#[derive(Debug, Clone, PartialEq)]
pub enum AudioPreviewError {
    /// No output device exists right now (not latched: the next play
    /// retries the probe).
    NoDevice(String),
    /// The device has no usable output configuration.
    UnsupportedConfig(String),
    /// The device went away mid-session and a rebuild failed.
    DeviceUnavailable(String),
    /// Empty path / bad WAV spec / no frames / no source loaded.
    InvalidSource(String),
    /// ffmpeg temp decode failed (message carries the stderr tail).
    Decode(String),
    /// cpal stream build/play failure (first error).
    Stream(String),
    /// A worker/engine thread could not be spawned.
    Spawn(String),
}

impl AudioPreviewError {
    /// Stable machine code for logging/UI branching.
    pub fn code(&self) -> &'static str {
        match self {
            Self::NoDevice(_) => "no-device",
            Self::UnsupportedConfig(_) => "unsupported-config",
            Self::DeviceUnavailable(_) => "device-unavailable",
            Self::InvalidSource(_) => "invalid-source",
            Self::Decode(_) => "decode",
            Self::Stream(_) => "stream",
            Self::Spawn(_) => "spawn",
        }
    }
}

impl fmt::Display for AudioPreviewError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoDevice(message) => {
                write!(f, "{}", error_message(message, "no output device"))
            }
            Self::UnsupportedConfig(message) => write!(
                f,
                "{}",
                error_message(message, "unsupported audio output configuration")
            ),
            Self::DeviceUnavailable(message) => write!(
                f,
                "{}",
                error_message(message, "audio output device unavailable")
            ),
            Self::InvalidSource(message) => write!(
                f,
                "{}",
                error_message(message, "invalid preview audio source")
            ),
            Self::Decode(message) => {
                write!(f, "{}", error_message(message, "preview audio decode failed"))
            }
            Self::Stream(message) => {
                write!(f, "{}", error_message(message, "preview audio stream failed"))
            }
            Self::Spawn(message) => write!(
                f,
                "{}",
                error_message(message, "failed to start preview audio thread")
            ),
        }
    }
}

impl std::error::Error for AudioPreviewError {}

/// Events drained from [`AudioPreviewHandle::drain_events`].
///
/// Deviation from the design sketch (which listed
/// `Started/Paused/Ended/Underrun/DeviceLost/Failed`): the task spec
/// for this module pins this four-variant surface -- `Ended` maps to
/// `Finished`, `DeviceLost` maps to `StreamError`, `Failed` maps to
/// `EngineError`/`StreamError`, starts/pauses are observable via
/// `is_playing()`, and underruns are counted
/// ([`AudioPreviewHandle::underrun_count`]) rather than spammed.
#[derive(Debug, Clone, PartialEq)]
pub enum PreviewAudioEvent {
    /// A source validated and started streaming (frames = WAV frames,
    /// `duration_sec` = frames / sample_rate).
    Loaded { frames: u64, duration_sec: f64 },
    /// Load/decode/engine failure (before any cpal work for loads).
    EngineError(String),
    /// cpal device/stream failure (no device, build/play error, or a
    /// mid-playback stream error -- the device was lost).
    StreamError(String),
    /// Playback reached the end of the source (once per seek
    /// generation); silence thereafter until a seek or new play.
    Finished,
}

/// Alias under the design-sketch noun order.
pub type AudioPreviewEvent = PreviewAudioEvent;

// ---------------------------------------------------------------------------
// Source validation + decode-to-temp-WAV (design sections 4.1 / 5)
// ---------------------------------------------------------------------------

/// A validated, ready-to-stream WAV (design section 5). For
/// [`AudioPreviewHandle::load`] the path is an owned temp the handle
/// deletes on unload/replace/shutdown; for `load_wav` the caller's
/// file is never deleted.
#[derive(Debug, Clone, PartialEq)]
pub struct PreviewAudioSource {
    /// The WAV file to stream.
    pub wav_path: PathBuf,
    /// WAV sample rate in Hz (48,000 for decoded temps; any positive
    /// rate is accepted and converted by [`output_step`]).
    pub sample_rate: u32,
    /// WAV channel count.
    pub channels: u16,
    /// Total frames (`duration()` from hound).
    pub total_frames: u64,
    /// `total_frames / sample_rate`.
    pub duration_sec: f64,
}

impl PreviewAudioSource {
    /// Open + validate a WAV at `path` (16-bit int PCM or 32-bit float,
    /// non-zero channels/rate, at least one frame). `Err(String)` --
    /// never a panic -- mirroring `waveform::peaks_from_decoded_wav`.
    pub fn from_wav(path: &Path) -> Result<Self, String> {
        validate_wav_source(path)
    }
}

/// Validation core shared by [`PreviewAudioSource::from_wav`],
/// [`decode_preview_wav`] and the engine's load path.
fn validate_wav_source(path: &Path) -> Result<PreviewAudioSource, String> {
    if path.as_os_str().is_empty() {
        return Err("preview audio path is empty".to_string());
    }
    let mut reader = hound::WavReader::open(path)
        .map_err(|err| format!("failed to open preview audio {}: {err}", path.display()))?;
    let spec = reader.spec();
    if spec.channels == 0 {
        return Err(format!(
            "preview audio wav has no channels: {}",
            path.display()
        ));
    }
    if spec.sample_rate == 0 {
        return Err(format!(
            "preview audio wav has a zero sample rate: {}",
            path.display()
        ));
    }
    match (spec.sample_format, spec.bits_per_sample) {
        (hound::SampleFormat::Int, 16) | (hound::SampleFormat::Float, 32) => {}
        (format, bits) => {
            return Err(format!(
                "unsupported preview audio wav format (format={format:?} bits_per_sample={bits}): {}",
                path.display()
            ));
        }
    }
    let frames = reader.duration() as u64;
    if frames == 0 {
        return Err(format!(
            "preview audio wav has no frames: {}",
            path.display()
        ));
    }
    Ok(PreviewAudioSource {
        duration_sec: frames as f64 / spec.sample_rate as f64,
        wav_path: path.to_path_buf(),
        sample_rate: spec.sample_rate,
        channels: spec.channels,
        total_frames: frames,
    })
}

static PREVIEW_TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Unique temp WAV path for one preview decode:
/// `openreel-preview-audio-<pid>-<counter>.wav` under
/// `std::env::temp_dir()` (design section 4.1). Two calls always
/// differ within a process.
pub fn preview_temp_wav_path() -> PathBuf {
    let counter = PREVIEW_TEMP_COUNTER.fetch_add(1, Ordering::SeqCst);
    std::env::temp_dir().join(format!(
        "openreel-preview-audio-{}-{counter}.wav",
        std::process::id()
    ))
}

/// Hash-keyed programme-preview cache path:
/// `std::env::temp_dir()/openreel-preview-audio/<hash>.wav` — the hash-named
/// location from `PREVIEW-AUDIO-P1-SPEC.md` D5 — with `hash` rendered as
/// zero-padded 16-digit lowercase hex. Pure and stable: the same `hash`
/// always yields the same path, distinct hashes yield distinct paths, and
/// no directory/file is created by this function (creating the
/// `openreel-preview-audio` directory and evicting stale entries is the
/// app-side render worker's job, follow-up).
pub fn programme_cache_path(hash: u64) -> PathBuf {
    std::env::temp_dir()
        .join("openreel-preview-audio")
        .join(format!("{hash:016x}.wav"))
}

/// Whether a programme WAV for `hash` is present as a regular file at
/// [`programme_cache_path`]. Filesystem check only; no validation of the
/// file's contents.
pub fn programme_wav_is_cached(hash: u64) -> bool {
    programme_cache_path(hash).is_file()
}

/// ffmpeg argv decoding `input` to the stereo 48 kHz 16-bit PCM WAV at
/// `output`, delegating to
/// `editor_core::decode_args::build_audio_wav_args` with `(2, 48000)`:
/// `-hide_banner -protocol_whitelist file -i <in> -vn -ac 2 -ar 48000
/// -c:a pcm_s16le -f wav <out>`. Paths convert via `to_string_lossy`
/// for that builder's `&str` parameters (the `(2, 48000)` constants
/// always pass its validation, so the fallback is unreachable-but-safe
/// and keeps non-UTF-8 paths verbatim if it ever fires).
pub fn build_preview_decode_args(input: &Path, output: &Path) -> Vec<OsString> {
    match editor_core::decode_args::build_audio_wav_args(
        &input.to_string_lossy(),
        &output.to_string_lossy(),
        PREVIEW_CHANNELS as u32,
        PREVIEW_SAMPLE_RATE_HZ,
    ) {
        Ok(args) => args.into_iter().map(OsString::from).collect(),
        Err(_) => vec![
            OsString::from("-hide_banner"),
            OsString::from("-protocol_whitelist"),
            OsString::from("file"),
            OsString::from("-i"),
            input.as_os_str().to_os_string(),
            OsString::from("-vn"),
            OsString::from("-ac"),
            OsString::from("2"),
            OsString::from("-ar"),
            OsString::from("48000"),
            OsString::from("-c:a"),
            OsString::from("pcm_s16le"),
            OsString::from("-f"),
            OsString::from("wav"),
            output.as_os_str().to_os_string(),
        ],
    }
}

/// Blocking decode runner (worker threads only): exists-checks
/// `ffmpeg`, runs [`build_preview_decode_args`] via `Command::output`
/// (stdin null, no window on Windows), requires a non-empty validated
/// WAV at `output`, and surfaces the stderr tail on failure. On
/// success the temp at `output` is the caller's to own and delete
/// (the load-source worker deletes it on every failure path).
pub fn decode_preview_wav(
    ffmpeg: &Path,
    input: &Path,
    output: &Path,
) -> Result<PreviewAudioSource, String> {
    if ffmpeg.as_os_str().is_empty() {
        return Err("ffmpeg path is empty".to_string());
    }
    if !ffmpeg.exists() {
        return Err(format!("ffmpeg not found: {}", ffmpeg.display()));
    }
    if input.as_os_str().is_empty() {
        return Err("preview audio input path is empty".to_string());
    }
    if output.as_os_str().is_empty() {
        return Err("preview audio output path is empty".to_string());
    }
    let argv = build_preview_decode_args(input, output);
    let mut command = Command::new(ffmpeg);
    command
        .args(argv.iter().map(|arg| arg.as_os_str()))
        .stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW: a console-less GUI process must not flash
        // a terminal (waveform/playback spawn convention).
        command.creation_flags(0x0800_0000);
    }
    let spawned = command
        .output()
        .map_err(|err| format!("failed to run ffmpeg at {}: {err}", ffmpeg.display()))?;
    if !spawned.status.success() {
        let tail = editor_core::ffmpeg::stderr_tail(
            &String::from_utf8_lossy(&spawned.stderr),
            500,
        );
        return Err(if tail.is_empty() {
            format!("ffmpeg preview decode failed with {}", spawned.status)
        } else {
            format!(
                "ffmpeg preview decode failed with {}: {tail}",
                spawned.status
            )
        });
    }
    validate_wav_source(output).map_err(|err| {
        format!(
            "ffmpeg preview decode produced an unreadable wav {}: {err}",
            output.display()
        )
    })
}

// ---------------------------------------------------------------------------
// Ring buffer (design section 4.2): absolute-frame addressing, generation
// discipline, cyclic storage. The callback holds a fractional position;
// lookups are valid only inside [start_frame, start_frame + len).
// ---------------------------------------------------------------------------

/// Bounded interleaved-f32-stereo ring with absolute-frame addressing.
///
/// Pushes beyond capacity are refused (counted by the caller via the
/// return value, never overwritten) so the reader thread paces itself.
/// Every seek/load flushes with a new generation; blocks pushed under
/// a stale generation are dropped by [`Self::push`]. Lookups outside
/// the buffered window return silence; fractional reads interpolate
/// linearly between `floor(pos)` and the next frame (silence past the
/// last buffered frame, so the tail fades out over one frame).
#[derive(Debug, Clone, PartialEq)]
pub struct RingBuffer {
    samples: Vec<f32>,
    capacity_frames: usize,
    start_frame: u64,
    buffered_frames: usize,
    generation: u64,
    eof: bool,
}

impl Default for RingBuffer {
    fn default() -> Self {
        Self::new(RING_CAPACITY_FRAMES)
    }
}

impl RingBuffer {
    /// Ring of `capacity_frames` stereo frames. A zero capacity
    /// sanitizes to 1 so modulo addressing can never panic.
    pub fn new(capacity_frames: usize) -> Self {
        let capacity_frames = capacity_frames.max(1);
        Self {
            samples: vec![0.0; capacity_frames.saturating_mul(2)],
            capacity_frames,
            start_frame: 0,
            buffered_frames: 0,
            generation: 0,
            eof: false,
        }
    }

    /// Maximum frames the ring can hold.
    pub fn capacity_frames(&self) -> usize {
        self.capacity_frames
    }

    /// Absolute frame of the first buffered frame.
    pub fn start_frame(&self) -> u64 {
        self.start_frame
    }

    /// Frames currently buffered inside the window.
    pub fn len_frames(&self) -> usize {
        self.buffered_frames
    }

    /// Design-sketch alias for [`Self::len_frames`].
    pub fn available_frames(&self) -> usize {
        self.buffered_frames
    }

    /// Generation of the current window; pushes must match it.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Whether the reader reported end-of-file for this generation.
    pub fn is_eof(&self) -> bool {
        self.eof
    }

    /// Append interleaved stereo frames under `generation`; returns
    /// the number of frames accepted (0 for a stale generation, less
    /// than offered when the ring fills). A trailing unpaired sample
    /// in `interleaved` is ignored.
    pub fn push(&mut self, interleaved: &[f32], generation: u64) -> usize {
        if generation != self.generation {
            return 0;
        }
        let incoming = interleaved.len() / 2;
        let space = self.capacity_frames - self.buffered_frames.min(self.capacity_frames);
        let accepted = incoming.min(space);
        for index in 0..accepted {
            let absolute = self
                .start_frame
                .saturating_add(self.buffered_frames as u64)
                .saturating_add(index as u64);
            let slot = (absolute % self.capacity_frames as u64) as usize;
            self.samples[slot * 2] = interleaved[index * 2];
            self.samples[slot * 2 + 1] = interleaved[index * 2 + 1];
        }
        self.buffered_frames += accepted;
        accepted
    }

    /// Drop every buffered frame and re-window at `at_frame` under
    /// `generation` (also clears EOF). This is the seek primitive.
    pub fn flush(&mut self, at_frame: u64, generation: u64) {
        self.start_frame = at_frame;
        self.buffered_frames = 0;
        self.generation = generation;
        self.eof = false;
    }

    /// Mark end-of-file for `generation` (ignored when stale).
    /// Lookups past the last frame keep returning silence.
    pub fn set_eof(&mut self, generation: u64) {
        if generation == self.generation {
            self.eof = true;
        }
    }

    /// Drop all frames before absolute `frame` (the callback's
    /// consumption watermark; frees capacity for the reader).
    pub fn prune_before(&mut self, frame: u64) {
        if frame <= self.start_frame {
            return;
        }
        let drop_frames = (frame - self.start_frame).min(self.buffered_frames as u64) as usize;
        self.start_frame += drop_frames as u64;
        self.buffered_frames -= drop_frames;
    }

    /// Frame at an absolute index, or silence outside the window.
    pub fn frame_at(&self, absolute_frame: u64) -> (f32, f32) {
        if absolute_frame < self.start_frame {
            return (0.0, 0.0);
        }
        let offset = absolute_frame - self.start_frame;
        if offset >= self.buffered_frames as u64 {
            return (0.0, 0.0);
        }
        let slot = (absolute_frame % self.capacity_frames as u64) as usize;
        (self.samples[slot * 2], self.samples[slot * 2 + 1])
    }

    /// Linear interpolation at fractional absolute `pos_frames`
    /// between `floor(pos)` and `floor(pos) + 1`. Non-finite or
    /// negative positions are silence.
    pub fn sample_at(&self, pos_frames: f64) -> (f32, f32) {
        if !pos_frames.is_finite() || pos_frames < 0.0 {
            return (0.0, 0.0);
        }
        let base_f = pos_frames.floor();
        let frac = (pos_frames - base_f) as f32;
        let base = base_f as u64;
        let a = self.frame_at(base);
        if frac == 0.0 {
            return a;
        }
        let b = self.frame_at(base.saturating_add(1));
        (a.0 + (b.0 - a.0) * frac, a.1 + (b.1 - a.1) * frac)
    }
}

// ---------------------------------------------------------------------------
// Transport diff (design sections 4.3 / 5): the audio twin of the pump
// seek detector. Pure snapshot -> command mapping for the integrator.
// ---------------------------------------------------------------------------

/// One frame's canonical-transport snapshot for the audio diff.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct TransportSnapshot {
    pub playing: bool,
    pub rate: f64,
    pub playhead_sec: f64,
    pub loop_enabled: bool,
}

/// Audio command derived from a transport transition.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AudioCommand {
    /// Paused -> playing: seek to this position and start together.
    PlayAt(f64),
    /// Playing -> paused (incl. rate 0 and reverse shuttle).
    Pause,
    /// Jump beyond tolerance (seek/step/loop wrap): preserve the
    /// playing gate, reposition silently, refill the ring.
    Seek(f64),
    /// Rate changed while playing (atomic, no thread hop needed in
    /// the handle; the command exists for diff completeness).
    SetRate(f64),
    /// Sub-tolerance motion: nothing to do.
    None,
}

fn snapshot_is_audibly_playing(snapshot: &TransportSnapshot) -> bool {
    snapshot.playing && clamp_rate_preview(snapshot.rate) > 0.0
}

/// Pure transport diff (design section 4.3 table):
///
/// - reverse rate (`rate < 0`, finite) while playing -> [`AudioCommand::Pause`]
///   (reverse preview is silent-and-labelled, never garbage);
/// - playing -> not playing -> `Pause`;
/// - not playing -> playing -> `PlayAt(playhead)`;
/// - both playing and the playhead jumped by more than
///   [`SEEK_CLOCK_TOLERANCE_SEC`] (seek/step, and loop wraps fall out
///   of the same backward-jump detector) -> `Seek(playhead)`;
/// - both playing, no jump, sanitized rate changed -> `SetRate`;
/// - paused-to-paused jumps beyond tolerance -> `Seek`;
/// - everything else -> `None`.
///
/// Positions clamp into `0..=duration_sec` when the duration is known.
pub fn transport_command_for(
    prev: &TransportSnapshot,
    cur: &TransportSnapshot,
    duration_sec: f64,
) -> AudioCommand {
    let prev_playing = snapshot_is_audibly_playing(prev);
    let cur_playing = snapshot_is_audibly_playing(cur);
    let cur_pos = clamp_position_sec(cur.playhead_sec, duration_sec);
    let prev_pos = clamp_position_sec(prev.playhead_sec, duration_sec);

    if cur.playing && cur.rate.is_finite() && cur.rate < 0.0 {
        return AudioCommand::Pause;
    }
    if !cur_playing {
        if prev_playing {
            return AudioCommand::Pause;
        }
        if (cur_pos - prev_pos).abs() > SEEK_CLOCK_TOLERANCE_SEC {
            return AudioCommand::Seek(cur_pos);
        }
        return AudioCommand::None;
    }
    if !prev_playing {
        return AudioCommand::PlayAt(cur_pos);
    }
    if (cur_pos - prev_pos).abs() > SEEK_CLOCK_TOLERANCE_SEC {
        return AudioCommand::Seek(cur_pos);
    }
    let prev_rate = clamp_rate_preview(prev.rate);
    let cur_rate = clamp_rate_preview(cur.rate);
    if cur_rate != prev_rate {
        return AudioCommand::SetRate(cur_rate);
    }
    AudioCommand::None
}

// ---------------------------------------------------------------------------
// Status text (design section 6 status row + task format)
// ---------------------------------------------------------------------------

/// One-line preview-audio status for the status row.
///
/// - a latched error wins: `Audio unavailable: {error}`;
/// - reverse shuttle: `Audio: reverse shuttle silent`;
/// - no source: `Audio: no source loaded`;
/// - otherwise the task format `Audio: {pos:.1}s / {dur:.1}s`, with the
///   position clamped into the duration.
pub fn status_text_for(
    position_sec: f64,
    duration_sec: f64,
    playing: bool,
    reverse: bool,
    error: Option<&str>,
) -> String {
    let _ = playing;
    if let Some(error) = error {
        let error = error.trim();
        if !error.is_empty() {
            return format!("Audio unavailable: {error}");
        }
    }
    if reverse {
        return "Audio: reverse shuttle silent".to_string();
    }
    let duration = if duration_sec.is_finite() && duration_sec > 0.0 {
        duration_sec
    } else {
        return "Audio: no source loaded".to_string();
    };
    let pos = clamp_position_sec(position_sec, duration);
    format!("Audio: {pos:.1}s / {duration:.1}s")
}

/// Design-sketch name for [`status_text_for`]; identical semantics.
pub fn pump_status_text_for(
    position_sec: f64,
    duration_sec: f64,
    playing: bool,
    reverse: bool,
    error: Option<&str>,
) -> String {
    status_text_for(position_sec, duration_sec, playing, reverse, error)
}

/// One-line label for the preview backend itself (distinct from the
/// playback status row in [`status_text_for`]).
///
/// There is no backend/status enum in this file: backend state is the
/// free fields on [`AudioPreviewHandle`] / `SharedState` -- whether the
/// engine thread has been spawned (`cmd_tx.is_some()`, lazy: probed on
/// first use, see [`AudioPreviewHandle::new`] /
/// [`AudioPreviewHandle::try_new`]) and the output device the stream
/// was built on (`SharedState::device_name`, surfaced by
/// [`AudioPreviewHandle::device_name`]; `None` until a stream build
/// records one). This helper composes exactly those two fields:
///
/// - `backend_present == false` -> `"Audio preview: not initialized"`,
///   regardless of `device_name` (a stale device name with no backend
///   is not ready);
/// - `backend_present == true` with `device_name` `Some` of a non-blank
///   name -> `"Audio preview: ready ({name})"`, with surrounding
///   whitespace on the name trimmed
///   (e.g. `"Audio preview: ready (Speakers)"`);
/// - `backend_present == true` with `device_name` `None` or blank ->
///   `"Audio preview: ready"`.
///
/// "Ready" here means only that the backend/engine is present; it does
/// not assert that a source is loaded or that a device exists -- those
/// are [`status_text_for`]'s and [`output_device_summary`]'s jobs.
pub fn preview_backend_label_for(backend_present: bool, device_name: Option<&str>) -> String {
    if !backend_present {
        return "Audio preview: not initialized".to_string();
    }
    match device_name.and_then(trimmed_nonempty) {
        Some(name) => format!("Audio preview: ready ({name})"),
        None => "Audio preview: ready".to_string(),
    }
}

// ---------------------------------------------------------------------------
// Audio output device enumeration + selection (MIGRATION 3.9.5 PARTIAL,
// T1711): lib-side enumeration/resolution only. Routing the preview
// stream to a selected device is T2009 (`resolve_preview_device` +
// the `*_with_device` loads); persisting the selection (a settings
// field holding `Option<String>`; `None`/blank = system default)
// remains a follow-up owned by the caller.
// ---------------------------------------------------------------------------

/// Trimmed, non-empty device name from a cpal enumeration; `None` for
/// blank names. Mirrors `voiceover::trimmed_nonempty` (private there,
/// read-only reference).
fn trimmed_nonempty(name: &str) -> Option<String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// One enumerated audio output device. `name` is the trimmed device
/// name as reported by cpal (devices from
/// [`enumerate_output_devices`] always have a trimmed, non-empty
/// name); `is_default` marks the system-default output, if the
/// platform could name it (enumeration marks at most one entry).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioDeviceInfo {
    /// Trimmed output device name (e.g. `"Speakers"`).
    pub name: String,
    /// Whether this is the system-default output device.
    pub is_default: bool,
}

/// Enumerate audio output devices via the default cpal host, marking
/// the entry whose trimmed name equals the default output device's
/// trimmed name.
///
/// Never panics: an unavailable host (`cpal::available_hosts()` empty)
/// or a failed `output_devices()` call yields an empty vec, a device
/// whose `name()` fails or is blank-after-trimming is skipped, and a
/// default device whose `name()` fails simply leaves every entry
/// unmarked (`is_default == false`, since the comparison is against
/// no name). Only the first name-matching entry is marked, so the
/// result contains at most one default even if the platform reports
/// duplicate names.
pub fn enumerate_output_devices() -> Vec<AudioDeviceInfo> {
    if cpal::available_hosts().is_empty() {
        return Vec::new();
    }
    let host = cpal::default_host();
    let default_name = host
        .default_output_device()
        .and_then(|device| device.name().ok())
        .and_then(|name| trimmed_nonempty(&name));
    let iter = match host.output_devices() {
        Ok(iter) => iter,
        Err(_) => return Vec::new(),
    };
    let mut devices = Vec::new();
    let mut default_claimed = false;
    for device in iter {
        if let Ok(name) = device.name() {
            if let Some(trimmed) = trimmed_nonempty(&name) {
                let is_default =
                    !default_claimed && default_name.as_deref() == Some(trimmed.as_str());
                if is_default {
                    default_claimed = true;
                }
                devices.push(AudioDeviceInfo {
                    name: trimmed,
                    is_default,
                });
            }
        }
    }
    devices
}

/// Resolve which output device name a caller should open.
///
/// - `None`, or `Some` blank/whitespace-only: the device marked
///   `is_default` (first such entry with a usable name), else the
///   first entry with a usable name — i.e. the system default when
///   known. Surrounding whitespace on device names is never
///   significant (names are compared and returned trimmed).
/// - `Some(name)`: an exact, case-sensitive match of the trimmed
///   request against a trimmed device name; the canonical (trimmed)
///   device name is returned. No match yields `None` — the caller
///   then explicitly falls back to the system-default device, so a
///   vanished remembered device never silently routes to a wrong
///   named device here.
///
/// `None` overall when `devices` has no usable (non-blank) name.
pub fn resolve_output_device_name(
    requested: Option<&str>,
    devices: &[AudioDeviceInfo],
) -> Option<String> {
    if let Some(wanted) = requested.and_then(|name| trimmed_nonempty(name)) {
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

/// One-line summary of the effective default output device, using
/// exactly two shapes: `"System default: {name}"` (with `name` from
/// [`resolve_output_device_name`] for `None` — the marked default
/// when present, else the first usable device) or, when no usable
/// device exists, `"No output devices"`.
pub fn output_device_summary(devices: &[AudioDeviceInfo]) -> String {
    match resolve_output_device_name(None, devices) {
        Some(name) => format!("System default: {name}"),
        None => "No output devices".to_string(),
    }
}

// ---------------------------------------------------------------------------
// Audio output device object lookup by name (T1861, follow-up to the
// T1711 enumeration above): resolves a live `cpal::Device` object only.
// Opening a stream on a named device in the preview backend is T2009
// (`resolve_preview_device` below); persisting the selection (the
// T1755 settings field) remains the caller's follow-up -- these
// helpers never open a stream.
// ---------------------------------------------------------------------------

/// Find a live output device object by name via the default cpal host,
/// mirroring the voiceover input-device lookup pattern (trimmed
/// exact-match iteration over the host's devices).
///
/// - A blank / whitespace-only `name` yields
///   `Err("device name must not be empty")` without touching the host.
/// - Otherwise the request is trimmed and compared (exact,
///   case-sensitive) against each device's trimmed `name()`; devices
///   whose `name()` fails are skipped, like [`enumerate_output_devices`].
/// - The first match yields `Ok(device)`.
/// - No match -- including no available host or a failed
///   `output_devices()` enumeration -- yields
///   `Err(format!("output device not found: {name}"))`.
///
/// Never panics and never opens a stream.
pub fn find_output_device_by_name(name: &str) -> Result<cpal::Device, String> {
    let wanted = match trimmed_nonempty(name) {
        Some(wanted) => wanted,
        None => return Err("device name must not be empty".to_string()),
    };
    if cpal::available_hosts().is_empty() {
        return Err(format!("output device not found: {name}"));
    }
    let host = cpal::default_host();
    let iter = match host.output_devices() {
        Ok(iter) => iter,
        Err(_) => return Err(format!("output device not found: {name}")),
    };
    for device in iter {
        if let Ok(device_name) = device.name() {
            if trimmed_nonempty(&device_name).as_deref() == Some(wanted.as_str()) {
                return Ok(device);
            }
        }
    }
    Err(format!("output device not found: {name}"))
}

/// The system-default output device object, as a `Result`.
///
/// Wrapper over the host's `default_output_device()` probe already used
/// in this file (`enumerate_output_devices` /
/// `build_preview_output_stream`): `Ok(device)` when the platform
/// reports a default output device, `Err("no output device")` when no
/// audio host is available or there is no default. Never panics and
/// never opens a stream.
pub fn default_output_device_or_err() -> Result<cpal::Device, String> {
    if cpal::available_hosts().is_empty() {
        return Err("no output device".to_string());
    }
    let host = cpal::default_host();
    host.default_output_device()
        .ok_or_else(|| "no output device".to_string())
}

/// Resolve the preview stream's output device for a requested name
/// (T2009 named-device routing).
///
/// - `None`, or `Some` blank/whitespace-only: `Ok(None)` -- the
///   caller keeps the existing default-device probe in
///   `build_preview_output_stream` unchanged (no host is touched
///   here for these inputs).
/// - `Some(name)` non-blank: the request is trimmed and resolved via
///   [`find_output_device_by_name`] to `Ok(Some(device))`, or that
///   helper's `Err` (`"output device not found: {name}"`) when no
///   such device exists.
///
/// Never panics and never opens a stream.
pub(crate) fn resolve_preview_device(name: Option<&str>) -> Result<Option<cpal::Device>, String> {
    match name.and_then(trimmed_nonempty) {
        None => Ok(None),
        Some(wanted) => find_output_device_by_name(&wanted).map(Some),
    }
}

// ---------------------------------------------------------------------------
// Preview output meter tap (T2841, meters audit slice A1): pure stereo
// peak/RMS accumulation over the post-master-gain programme samples the
// cpal callback renders. Web parity (audit section 1.2): the web
// service (`audio-mixer-meter.ts:25-34,100`) measures a raw 2048-sample
// per-channel analyser window, `peak = max |s|`, `rms = sqrt(mean(s^2))`,
// polled every 50 ms while playing (`AudioMixer.tsx:387-444`), with NO
// decay/hold smoothing in the service itself. This tap keeps the same
// measure math over its window (frames since the last snapshot, ~50 ms
// at poll cadence) and adds the native peak-hold decay (`mixer.rs`
// `METER_DECAY_TAU_SEC = 0.25` s, audit section 2.1b), which this meter
// applies by added-audio time -- the one deliberate divergence from
// web, so repeated snapshots decay to silence when no blocks arrive.
// The integrator must not blindly stack the mixer paint's own
// `tick_meter` decay on top of an already-decaying tap peak.
// Sanitizing mirrors `voiceover::rms_level_f32` (audit A1): samples go
// through `normalize_f32_sample` (NaN -> 0, +/-inf -> +/-1) instead of
// web's skip-non-finite rule -- identical for NaN, differing only for
// +/-inf.
// ---------------------------------------------------------------------------

/// Poll cadence of the web per-channel meter driver (50 ms while
/// playing; audit section 1.2). This tap's RMS window is "frames since
/// the last snapshot", so a poll at this cadence measures ~50 ms of
/// audio (~2,400 frames at 48 kHz). The decay below runs on added
/// audio time, not poll count, so polling faster or slower does not
/// skew the fall rate. The web window behind the same poll is
/// [`PREVIEW_METER_WINDOW_FRAMES`] samples.
pub const PREVIEW_METER_POLL_INTERVAL_SEC: f64 = 0.05;

/// Web analyser window behind the per-channel measure math
/// (`fftSize = 2048`; audit section 1.2). Cited for parity: this tap
/// accumulates whatever frames arrive between snapshots instead of a
/// fixed-size analyser buffer, so the constant is documentation, not
/// a cap. The polling cadence that reads such windows on web is
/// [`PREVIEW_METER_POLL_INTERVAL_SEC`].
pub const PREVIEW_METER_WINDOW_FRAMES: usize = 2048;

/// Peak-hold decay time constant in seconds, by added-audio time:
/// the held peak falls as `peak * exp(-elapsed / PREVIEW_METER_PEAK_DECAY_TAU_SEC)`
/// (~36.8 % after 0.25 s of added quiet), matching the native mixer
/// paint's `METER_DECAY_TAU_SEC` (audit section 2.1b); web's service
/// itself applies no decay (audit section 1.2 note).
pub const PREVIEW_METER_PEAK_DECAY_TAU_SEC: f64 = 0.25;

/// Sanitize one published block peak (callback stats path): NaN
/// becomes silence, everything else contributes its magnitude
/// (post-gain peaks may legitimately exceed 1.0 up to the 4.0 gain
/// ceiling, so no clamping to full scale here).
fn sanitize_block_peak(peak: f32) -> f32 {
    if peak.is_nan() {
        0.0
    } else {
        peak.abs()
    }
}

/// Sanitize one published block energy sum-of-squares: only finite
/// positive sums contribute; NaN / infinite / negative sums (poison
/// from impossible inputs) read as silence for that block.
fn sanitize_block_energy(sum_sq: f64) -> f64 {
    if sum_sq.is_finite() && sum_sq > 0.0 {
        sum_sq
    } else {
        0.0
    }
}

/// Stereo peak/RMS accumulator for the preview output tap (T2841/A1).
///
/// `add_block` folds interleaved stereo frames into the current
/// window (peak + energy + frame count per channel); the callback
/// instead accumulates block-local scalars over its post-gain frames
/// and publishes once per block via `add_block_stats` (same math, no
/// interleaved buffer, no allocation). `snapshot` consumes the
/// window: it returns `(peak_l, peak_r, rms_l, rms_r)` where the RMS
/// covers exactly the frames added since the previous snapshot, and
/// the peak is the larger of that window's peak and the held peak
/// decayed by the window's added-audio duration
/// (`exp(-frames / (PREVIEW_SAMPLE_RATE_HZ * PREVIEW_METER_PEAK_DECAY_TAU_SEC))`;
/// the decay clock assumes the 48 kHz preview rate, so a different
/// device rate only skews the fall slightly). The returned peak
/// becomes the new held peak; the window peak/energy/count clear.
/// An empty snapshot (no frames added, e.g. while paused) therefore
/// returns the held peak unchanged with `0.0` RMS -- paused decay to
/// silence is the caller's `tick_meter` job (audit A1: gated/paused
/// blocks publish nothing, UI decays). `reset` clears everything,
/// held peak included, and runs on every seek/load/stop generation
/// change (see `RingShared::flush_and_reposition`).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct PeakRmsMeter {
    held_peak_l: f32,
    held_peak_r: f32,
    window_peak_l: f32,
    window_peak_r: f32,
    sum_sq_l: f64,
    sum_sq_r: f64,
    window_frames: u64,
}

impl PeakRmsMeter {
    /// A silent meter (no held peak, empty window).
    pub fn new() -> Self {
        Self::default()
    }

    /// Fold one interleaved-stereo block into the current window.
    /// Samples sanitize through `normalize_f32_sample` (voiceover
    /// rule: NaN -> 0, +/-inf -> +/-1, clamped to full scale), so
    /// this path measures normalised-domain audio. A trailing
    /// unpaired sample (odd slice length) is ignored, like
    /// [`interpolate_at`]. Pure: no allocation, no locking.
    pub fn add_block(&mut self, interleaved_stereo: &[f32]) {
        for pair in interleaved_stereo.chunks_exact(2) {
            let left = normalize_f32_sample(pair[0]) as f64;
            let right = normalize_f32_sample(pair[1]) as f64;
            self.window_peak_l = self.window_peak_l.max(left.abs() as f32);
            self.window_peak_r = self.window_peak_r.max(right.abs() as f32);
            self.sum_sq_l += left * left;
            self.sum_sq_r += right * right;
            self.window_frames += 1;
        }
    }

    /// Publish one callback block's pre-accumulated stats (the
    /// realtime path: block-local peak/energy over post-gain frames,
    /// no per-frame call into the shared store). Peaks sanitize via
    /// [`sanitize_block_peak`] (magnitude kept, NaN -> 0) and
    /// energies via [`sanitize_block_energy`]; a zero frame count
    /// publishes nothing.
    pub(crate) fn add_block_stats(
        &mut self,
        peak_l: f32,
        peak_r: f32,
        sum_sq_l: f64,
        sum_sq_r: f64,
        frames: u64,
    ) {
        if frames == 0 {
            return;
        }
        self.window_peak_l = self.window_peak_l.max(sanitize_block_peak(peak_l));
        self.window_peak_r = self.window_peak_r.max(sanitize_block_peak(peak_r));
        self.sum_sq_l += sanitize_block_energy(sum_sq_l);
        self.sum_sq_r += sanitize_block_energy(sum_sq_r);
        self.window_frames = self.window_frames.saturating_add(frames);
    }

    /// Consume the window and return
    /// `(peak_l, peak_r, rms_l, rms_r)` -- see the type docs for the
    /// decay/consume semantics. RMS/peak may exceed `1.0` on the
    /// post-gain callback path (gain ceiling 4.0); clamping for
    /// display is the caller's job.
    pub fn snapshot(&mut self) -> (f32, f32, f32, f32) {
        let elapsed_sec = self.window_frames as f64 / PREVIEW_SAMPLE_RATE_HZ as f64;
        let decay = (-elapsed_sec / PREVIEW_METER_PEAK_DECAY_TAU_SEC).exp() as f32;
        let peak_l = self.window_peak_l.max(self.held_peak_l * decay);
        let peak_r = self.window_peak_r.max(self.held_peak_r * decay);
        let (rms_l, rms_r) = if self.window_frames > 0 {
            let frames = self.window_frames as f64;
            (
                (self.sum_sq_l / frames).sqrt() as f32,
                (self.sum_sq_r / frames).sqrt() as f32,
            )
        } else {
            (0.0, 0.0)
        };
        self.held_peak_l = peak_l;
        self.held_peak_r = peak_r;
        self.window_peak_l = 0.0;
        self.window_peak_r = 0.0;
        self.sum_sq_l = 0.0;
        self.sum_sq_r = 0.0;
        self.window_frames = 0;
        (peak_l, peak_r, rms_l, rms_r)
    }

    /// Clear the window AND the held peak (seek/load/stop generation
    /// discipline; decay-to-silence must not leak across a jump).
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Frames accumulated since the last [`Self::snapshot`]
    /// (`0` = nothing published since: paused/gated, or already
    /// consumed this poll).
    pub fn frames_since_snapshot(&self) -> u64 {
        self.window_frames
    }
}

// ---------------------------------------------------------------------------
// Loudness tap (T2854, meters audit slice A2): callback-local K-filter
// sumsq accumulator publishing completed 100 ms sub-block energies.
//
// T2851 STOP honoured: the cpal callback must NOT call
// `LoudnessMeter::push_block` (its `block_energies: Vec` would grow in
// realtime). Instead (design option (a), verified by code read):
// `loudness_meter::k_weighting_coefficients` / `STEREO_WEIGHTS` /
// `SUBBLOCK_SEC` are `pub`, but the biquad step itself
// (`Biquad::process`) is private — so this module replicates that exact
// direct-form-I step locally from the published coefficients. The
// accumulator lives closure-locally in the cpal data callback (see
// `build_typed_output_stream`), feeds post-gain stereo frames inside
// the ring hold (no lock, no allocation), collects completed triples
// into a fixed stack array, and publishes them after the ring guard
// drops — like the A1 PeakRms publish — into a bounded mailbox mutex.
// The UI thread drains via `AudioPreviewHandle::take_loudness_subblocks`
// at ~10 Hz and feeds a `LoudnessMeter` there.
//
// STOP-report (parent, outside this file's confinement):
// 1. `loudness_meter.rs` needs an energy entry point (none exists):
//    `pub fn push_energies(&mut self, subblocks: &[(f64, f64, u32)])`
//    folding each triple as one completed sub-block:
//    energy = (sanitize(sum_l) + sanitize(sum_r)) / frames, pushed
//    into the same recent-ring / momentary / short-term /
//    block_energies bookkeeping as `close_subblock` (sanitize:
//    finite-and-positive else 0.0; skip `frames == 0`). Do not mix
//    `push_block` and `push_energies` on one meter instance. The
//    sums published here are already channel-weighted with
//    `STEREO_WEIGHTS` (currently [1.0, 1.0]) — do not re-weight.
// 2. `app.rs` owns the `LoudnessMeter` field + ~100 ms poll draining
//    `take_loudness_subblocks` into `push_energies` (anchors in the
//    T2854 delivery note) and resets it on seek/load/stop.
// 3. `mixer.rs::render_mixer_panel` gains the snapshot for its
//    M/S/I labels (signature change; anchors in the delivery note).
// ---------------------------------------------------------------------------

/// App poll cadence for the loudness tap (100 ms; one sub-block per
/// poll at the UI cadence, mirroring `loudness_meter::SUBBLOCK_SEC`).
pub const LOUDNESS_POLL_INTERVAL_SEC: f64 = SUBBLOCK_SEC;

/// Mailbox capacity in completed sub-blocks (64 x 100 ms = 6.4 s of
/// energies). Beyond this the oldest sub-block is dropped and counted
/// ([`LoudnessMailbox::dropped_subblocks`]) — dropping is honest, never
/// silent: a stalled UI loses the oldest energies and the parent can
/// see the count (and should treat integrated loudness as gapped).
pub const LOUDNESS_MAILBOX_CAPACITY_SUBBLOCKS: usize = 64;

/// One completed 100 ms sub-block: `(sum_l, sum_r, frames)` where the
/// sums are channel-weighted sums of squared K-filtered samples
/// accumulated over `frames` stereo frames (so the sub-block energy a
/// `LoudnessMeter` derives is `(sum_l + sum_r) / frames as f64`).
pub type LoudnessSubblock = (f64, f64, u32);

/// Sanitize one sample exactly like `loudness_meter` (module deviation
/// 3): finite passes through unclamped as `f64`, NaN/+/-inf is silence.
/// Deliberately NOT `normalize_f32_sample` (which clamps infinities to
/// +/-1): sanitize agreement with `LoudnessMeter::push_block` is the
/// point of this tap (pinned by the equivalence test below).
fn sanitize_loudness_sample(sample: f32) -> f64 {
    if sample.is_finite() {
        sample as f64
    } else {
        0.0
    }
}

/// Direct-form-I biquad state replicating `loudness_meter::Biquad`'s
/// (private) step exactly: `y = b0*x + b1*x1 + b2*x2 - a1*y1 - a2*y2`,
/// then shift. Coefficients come from the published
/// `loudness_meter` coefficient functions, never re-derived here.
#[derive(Debug, Clone, Copy)]
struct LoudnessBiquad {
    coeffs: BiquadCoefficients,
    x1: f64,
    x2: f64,
    y1: f64,
    y2: f64,
}

impl LoudnessBiquad {
    fn new(coeffs: BiquadCoefficients) -> Self {
        Self {
            coeffs,
            x1: 0.0,
            x2: 0.0,
            y1: 0.0,
            y2: 0.0,
        }
    }

    fn process(&mut self, x: f64) -> f64 {
        let c = &self.coeffs;
        let y = c.b0 * x + c.b1 * self.x1 + c.b2 * self.x2 - c.a1 * self.y1 - c.a2 * self.y2;
        self.x2 = self.x1;
        self.x1 = x;
        self.y2 = self.y1;
        self.y1 = y;
        y
    }

    fn reset(&mut self) {
        self.x1 = 0.0;
        self.x2 = 0.0;
        self.y1 = 0.0;
        self.y2 = 0.0;
    }
}

/// One channel's cascaded K pair (shelf, then RLB high-pass), mirroring
/// `loudness_meter::KWeightingFilter` (private there).
#[derive(Debug, Clone, Copy)]
struct LoudnessChannelFilter {
    shelf: LoudnessBiquad,
    high_pass: LoudnessBiquad,
}

impl LoudnessChannelFilter {
    fn new(coeffs: &crate::loudness_meter::KWeightingCoefficients) -> Self {
        Self {
            shelf: LoudnessBiquad::new(coeffs.shelf),
            high_pass: LoudnessBiquad::new(coeffs.high_pass),
        }
    }

    fn process(&mut self, x: f64) -> f64 {
        let shelved = self.shelf.process(x);
        self.high_pass.process(shelved)
    }

    fn reset(&mut self) {
        self.shelf.reset();
        self.high_pass.reset();
    }
}

/// Generation sentinel for a fresh accumulator (a real generation
/// collides with it only after `u64::MAX` flushes — unreachable).
const LOUDNESS_GENERATION_UNSET: u64 = u64::MAX;

/// Callback-local stereo K-filtered sum-of-squares accumulator
/// (T2854). Fed one post-gain stereo frame at a time via
/// [`Self::process_frame`]; every `subblock_len_frames` frames (100 ms
/// at the construction rate — the *device* rate in the callback, the
/// rate the K coefficients are derived for) it completes a
/// [`LoudnessSubblock`] `(sum_l, sum_r, frames)` and resets the sums.
/// Math mirrors `LoudnessMeter::push_block` exactly: same coefficients
/// (via `loudness_meter::k_weighting_coefficients`), same DF-I step,
/// same non-finite-to-silence sanitize, same `STEREO_WEIGHTS`
/// weighting, same sub-block length rounding
/// (`round(rate * SUBBLOCK_SEC).max(1)`). The per-channel sums are
/// accumulated separately and only added by the consumer, so the
/// combined energy matches the meter's single-sum accumulation up to
/// floating-point associativity (pinned within 1e-6 LU by test).
///
/// This type is `!Sync`-by-convention realtime state: in production it
/// is owned by the cpal callback closure and touched only there.
/// Generation discipline: engine-thread flushes bump the shared
/// loudness generation (see `SharedState::reset_loudness_for_flush`);
/// the callback calls [`Self::sync_generation`] inside the ring lock
/// each block, which zeroes filter state + open sums on a mismatch —
/// a seek/load/stop can therefore never leak pre-jump audio (or a
/// half-open sub-block) into the new generation. [`Self::reset`] is
/// the unconditional form (pure/test use).
#[derive(Debug, Clone, Copy)]
pub struct LoudnessSubblockAccumulator {
    sample_rate_hz: u32,
    subblock_len_frames: u32,
    filters: [LoudnessChannelFilter; 2],
    sum_sq_l: f64,
    sum_sq_r: f64,
    fill_frames: u32,
    generation: u64,
}

impl LoudnessSubblockAccumulator {
    /// Accumulator for `sample_rate_hz` (0 falls back to
    /// `loudness_meter::DEFAULT_SAMPLE_RATE_HZ`, like the meter).
    /// In the callback this is the device rate; the completed triples
    /// carry their frame count, so a consumer can form mean-square
    /// energies without knowing the rate.
    pub fn new(sample_rate_hz: u32) -> Self {
        let sample_rate_hz = if sample_rate_hz == 0 {
            DEFAULT_SAMPLE_RATE_HZ
        } else {
            sample_rate_hz
        };
        let coeffs = k_weighting_coefficients(sample_rate_hz);
        let subblock_len_frames =
            ((sample_rate_hz as f64 * SUBBLOCK_SEC).round() as u32).max(1);
        Self {
            sample_rate_hz,
            subblock_len_frames,
            filters: [
                LoudnessChannelFilter::new(&coeffs),
                LoudnessChannelFilter::new(&coeffs),
            ],
            sum_sq_l: 0.0,
            sum_sq_r: 0.0,
            fill_frames: 0,
            generation: LOUDNESS_GENERATION_UNSET,
        }
    }

    /// The (sanitized) rate the coefficients/sub-blocks assume.
    pub fn sample_rate_hz(&self) -> u32 {
        self.sample_rate_hz
    }

    /// Frames per completed sub-block (100 ms at `sample_rate_hz`).
    pub fn subblock_len_frames(&self) -> u32 {
        self.subblock_len_frames
    }

    /// Frames accumulated into the currently open sub-block.
    pub fn open_subblock_frames(&self) -> u32 {
        self.fill_frames
    }

    /// Generation this accumulator last synced to
    /// (`u64::MAX` until the first [`Self::sync_generation`]).
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Zero filter state, sums and fill (generation label unchanged —
    /// use [`Self::sync_generation`] for the flush-anchored form).
    pub fn reset(&mut self) {
        for filter in &mut self.filters {
            filter.reset();
        }
        self.sum_sq_l = 0.0;
        self.sum_sq_r = 0.0;
        self.fill_frames = 0;
    }

    /// Sync to `generation`, resetting first on a mismatch. Returns
    /// true when a reset happened (fresh accumulator: always true).
    pub fn sync_generation(&mut self, generation: u64) -> bool {
        if generation == self.generation {
            return false;
        }
        self.reset();
        self.generation = generation;
        true
    }

    /// Fold one stereo frame; returns the completed sub-block when
    /// this frame closes it (100 ms boundary), else `None`. No
    /// allocation, no locking — the callback path.
    pub fn process_frame(&mut self, left: f32, right: f32) -> Option<LoudnessSubblock> {
        let y_left = self.filters[0].process(sanitize_loudness_sample(left));
        let y_right = self.filters[1].process(sanitize_loudness_sample(right));
        self.sum_sq_l += STEREO_WEIGHTS[0] * y_left * y_left;
        self.sum_sq_r += STEREO_WEIGHTS[1] * y_right * y_right;
        self.fill_frames += 1;
        if self.fill_frames == self.subblock_len_frames {
            let completed = (self.sum_sq_l, self.sum_sq_r, self.fill_frames);
            self.sum_sq_l = 0.0;
            self.sum_sq_r = 0.0;
            self.fill_frames = 0;
            Some(completed)
        } else {
            None
        }
    }

    /// Fold an interleaved-stereo block, returning every sub-block it
    /// completes. Allocates (one entry per completed sub-block) —
    /// pure/test/UI-helper path, never the callback. A trailing
    /// unpaired sample is ignored, like `LoudnessMeter::push_block`.
    pub fn add_interleaved(&mut self, interleaved_stereo: &[f32]) -> Vec<LoudnessSubblock> {
        let mut completed = Vec::new();
        for pair in interleaved_stereo.chunks_exact(2) {
            if let Some(subblock) = self.process_frame(pair[0], pair[1]) {
                completed.push(subblock);
            }
        }
        completed
    }
}

/// Bounded FIFO mailbox for completed loudness sub-blocks
/// ([`LOUDNESS_MAILBOX_CAPACITY_SUBBLOCKS`]). The callback publishes
/// (after dropping the ring guard); the UI drains. When full, the
/// oldest entry is dropped and counted in
/// [`Self::dropped_subblocks`] (honest loss, surfaced on the handle);
/// [`Self::take`] does not reset the counter — only [`Self::clear`]
/// (generation reset) does.
#[derive(Debug, Clone)]
pub struct LoudnessMailbox {
    queue: VecDeque<LoudnessSubblock>,
    dropped_subblocks: u64,
}

impl Default for LoudnessMailbox {
    fn default() -> Self {
        Self::new()
    }
}

impl LoudnessMailbox {
    /// Empty mailbox at [`LOUDNESS_MAILBOX_CAPACITY_SUBBLOCKS`],
    /// preallocated to full capacity here (construction/handle
    /// thread) so the callback publish path never allocates: at
    /// capacity it overwrites via pop/push within the buffer.
    pub fn new() -> Self {
        Self {
            queue: VecDeque::with_capacity(LOUDNESS_MAILBOX_CAPACITY_SUBBLOCKS),
            dropped_subblocks: 0,
        }
    }

    /// Maximum queued sub-blocks.
    pub fn capacity(&self) -> usize {
        LOUDNESS_MAILBOX_CAPACITY_SUBBLOCKS
    }

    /// Queued sub-blocks awaiting a drain.
    pub fn len(&self) -> usize {
        self.queue.len()
    }

    pub fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }

    /// Sub-blocks dropped (oldest-first) since construction/last
    /// [`Self::clear`], plus any callback-side overflow the publisher
    /// reported via `extra_dropped` (see `SharedState` publish).
    pub fn dropped_subblocks(&self) -> u64 {
        self.dropped_subblocks
    }

    /// Publish one completed sub-block (drop-oldest when full).
    /// `frames == 0` triples are ignored (never produced by the
    /// accumulator); non-finite/negative sums sanitize to silence
    /// for that channel, mirroring the meter-side energy rules.
    pub(crate) fn publish_one(&mut self, subblock: LoudnessSubblock) {
        let (sum_l, sum_r, frames) = subblock;
        if frames == 0 {
            return;
        }
        let sum_l = if sum_l.is_finite() && sum_l > 0.0 { sum_l } else { 0.0 };
        let sum_r = if sum_r.is_finite() && sum_r > 0.0 { sum_r } else { 0.0 };
        if self.queue.len() >= LOUDNESS_MAILBOX_CAPACITY_SUBBLOCKS {
            self.queue.pop_front();
            self.dropped_subblocks = self.dropped_subblocks.saturating_add(1);
        }
        self.queue.push_back((sum_l, sum_r, frames));
    }

    /// Publish a slice of completed sub-blocks (callback path), plus
    /// `extra_dropped` sub-blocks the callback could not stage
    /// (fixed-array overflow — counted honestly, see
    /// `render_output_block`).
    pub(crate) fn publish(&mut self, subblocks: &[LoudnessSubblock], extra_dropped: u64) {
        for &subblock in subblocks {
            self.publish_one(subblock);
        }
        self.dropped_subblocks = self.dropped_subblocks.saturating_add(extra_dropped);
    }

    /// Drain every queued sub-block in FIFO order (UI poll).
    pub fn take(&mut self) -> Vec<LoudnessSubblock> {
        self.queue.drain(..).collect()
    }

    /// Drop every queued sub-block and zero the drop counter
    /// (seek/load/stop generation reset).
    pub fn clear(&mut self) {
        self.queue.clear();
        self.dropped_subblocks = 0;
    }
}

// ---------------------------------------------------------------------------
// Shared state (atomics read directly by the realtime callback)
// ---------------------------------------------------------------------------

struct SharedState {
    playing: AtomicBool,
    ended: AtomicBool,
    loaded: AtomicBool,
    reverse: AtomicBool,
    rate_bits: AtomicU32,
    volume_bits: AtomicU32,
    position_bits: AtomicU64,
    wav_rate: AtomicU32,
    total_frames: AtomicU64,
    underruns: AtomicU64,
    // Audit F-04: latched on the first contained render panic so the
    // failure is recorded once, not per block; cleared at each fresh
    // stream build (see `build_typed_output_stream`).
    callback_failed: AtomicBool,
    last_error: Mutex<Option<String>>,
    device_name: Mutex<Option<String>>,
    // Arc so the cpal error callback can own a clone of the same slot
    // the engine polls (build_typed_output_stream moves it into the
    // 'static error closure).
    stream_error_slot: Arc<Mutex<Option<String>>>,
    // T2841/A1 meter tap: the cpal callback publishes post-gain block
    // stats once per rendered block (one short lock, poison-recovering
    // like the voiceover RMS store's callback publish); the UI poll
    // consumes via `take_preview_meter_snapshot`. No alloc in the
    // callback: stats arrive as scalars in block-local accumulators.
    preview_meter: Mutex<PeakRmsMeter>,
    // T2854 loudness tap: completed-sub-block mailbox (separate small
    // mutex; callback publishes after dropping the ring guard like the
    // A1 tap, flush clears it under the ring lock — lock order
    // ring -> mailbox everywhere, UI takes it alone). The generation
    // counter anchors closure-local accumulator resets: flush bumps
    // it (engine-thread only, like the ring generation) and the
    // callback syncs its accumulator inside the ring lock per block.
    loudness_mailbox: Mutex<LoudnessMailbox>,
    loudness_generation: AtomicU64,
    // Device rate of the most recently built stream (the rate the
    // callback accumulator/K coefficients were built at); 0 until a
    // stream exists. Store-only at stream build, load-only elsewhere.
    loudness_rate: AtomicU32,
}

impl SharedState {
    fn new() -> Self {
        Self {
            playing: AtomicBool::new(false),
            ended: AtomicBool::new(false),
            loaded: AtomicBool::new(false),
            reverse: AtomicBool::new(false),
            rate_bits: AtomicU32::new(1.0f32.to_bits()),
            volume_bits: AtomicU32::new(1.0f32.to_bits()),
            position_bits: AtomicU64::new(0.0f64.to_bits()),
            wav_rate: AtomicU32::new(0),
            total_frames: AtomicU64::new(0),
            underruns: AtomicU64::new(0),
            callback_failed: AtomicBool::new(false),
            last_error: Mutex::new(None),
            device_name: Mutex::new(None),
            stream_error_slot: Arc::new(Mutex::new(None)),
            preview_meter: Mutex::new(PeakRmsMeter::new()),
            loudness_mailbox: Mutex::new(LoudnessMailbox::new()),
            loudness_generation: AtomicU64::new(0),
            loudness_rate: AtomicU32::new(0),
        }
    }

    fn rate(&self) -> f64 {
        clamp_rate_preview(f32::from_bits(self.rate_bits.load(Ordering::SeqCst)) as f64)
    }

    fn volume(&self) -> f32 {
        sanitize_volume(f32::from_bits(self.volume_bits.load(Ordering::SeqCst)))
    }

    fn position_frames(&self) -> f64 {
        let value = f64::from_bits(self.position_bits.load(Ordering::SeqCst));
        if value.is_finite() && value > 0.0 {
            value
        } else {
            0.0
        }
    }

    fn set_position_frames(&self, frames: f64) {
        let value = if frames.is_finite() && frames > 0.0 {
            frames
        } else {
            0.0
        };
        self.position_bits
            .store(value.to_bits(), Ordering::SeqCst);
    }

    fn duration_sec(&self) -> f64 {
        let rate = self.wav_rate.load(Ordering::SeqCst);
        let total = self.total_frames.load(Ordering::SeqCst);
        if rate == 0 || total == 0 {
            0.0
        } else {
            total as f64 / rate as f64
        }
    }

    fn set_last_error(&self, error: Option<String>) {
        *lock_mutex(&self.last_error) = error;
    }

    fn last_error(&self) -> Option<String> {
        lock_mutex(&self.last_error).clone()
    }

    /// Callback-side meter publish (T2841/A1): fold one rendered
    /// block's post-gain stats into the tap. One short
    /// poison-recovering lock per device block, no allocation --
    /// the voiceover callback's RMS-store publish shape.
    fn publish_meter_block(
        &self,
        peak_l: f32,
        peak_r: f32,
        sum_sq_l: f64,
        sum_sq_r: f64,
        frames: u64,
    ) {
        lock_mutex(&self.preview_meter)
            .add_block_stats(peak_l, peak_r, sum_sq_l, sum_sq_r, frames);
    }

    /// UI-side meter consume (T2841/A1): snapshot + clear the tap
    /// window (see [`PeakRmsMeter::snapshot`] for semantics).
    fn take_preview_meter_snapshot(&self) -> (f32, f32, f32, f32) {
        lock_mutex(&self.preview_meter).snapshot()
    }

    /// Frames in the tap window since the last consume (peek
    /// without clearing: `0` means the callback published nothing
    /// since -- paused/gated, or already consumed this poll).
    fn preview_meter_frames_since_snapshot(&self) -> u64 {
        lock_mutex(&self.preview_meter).frames_since_snapshot()
    }

    /// Drop the meter window + held peak (seek/load/stop flushes).
    fn reset_preview_meter(&self) {
        lock_mutex(&self.preview_meter).reset();
    }

    /// Current loudness generation (callback loads it inside the ring
    /// lock; flush bumps it — see `reset_loudness_for_flush`).
    fn loudness_generation(&self) -> u64 {
        self.loudness_generation.load(Ordering::SeqCst)
    }

    /// Callback-side loudness publish (T2854): after the ring guard
    /// drops. The generation check runs INSIDE the mailbox lock, and
    /// flush bumps the generation before clearing under the same
    /// lock, so a block rendered before a flush can never publish
    /// stale triples into the new generation (either it publishes
    /// first and the flush's clear wipes them, or it sees the new
    /// generation and skips). No allocation on this path (the deque
    /// is preallocated to mailbox capacity at construction).
    fn publish_loudness_subblocks(
        &self,
        generation: u64,
        subblocks: &[LoudnessSubblock],
        extra_dropped: u64,
    ) {
        let mut mailbox = lock_mutex(&self.loudness_mailbox);
        if generation != self.loudness_generation.load(Ordering::SeqCst) {
            return;
        }
        mailbox.publish(subblocks, extra_dropped);
    }

    /// UI-side loudness drain (100 ms poll): FIFO completed
    /// sub-blocks since the last take.
    fn take_loudness_subblocks(&self) -> Vec<LoudnessSubblock> {
        lock_mutex(&self.loudness_mailbox).take()
    }

    /// Sub-blocks dropped (mailbox overflow / callback staging
    /// overflow) since the last flush reset.
    fn loudness_dropped_subblocks(&self) -> u64 {
        lock_mutex(&self.loudness_mailbox).dropped_subblocks()
    }

    /// Flush-time loudness reset (engine thread, under the ring lock
    /// — lock order ring -> mailbox, matching the publish path which
    /// never holds the mailbox while taking the ring): bump the
    /// generation so the callback-local accumulator resets on its
    /// next block, and clear the mailbox. Bump BEFORE the clear
    /// (invariant documented on `publish_loudness_subblocks`).
    fn reset_loudness_for_flush(&self) {
        let next = next_generation(self.loudness_generation.load(Ordering::SeqCst));
        self.loudness_generation.store(next, Ordering::SeqCst);
        lock_mutex(&self.loudness_mailbox).clear();
    }
}

/// Ring + the condvar the reader waits on when the ring is full (the
/// callback notifies after pruning consumed frames; the reader also
/// wakes on a 20 ms timeout to drain seek/stop commands).
struct RingShared {
    inner: Mutex<RingBuffer>,
    space_available: Condvar,
}

impl RingShared {
    fn new(capacity_frames: usize) -> Self {
        Self {
            inner: Mutex::new(RingBuffer::new(capacity_frames)),
            space_available: Condvar::new(),
        }
    }

    /// Flush the ring and reposition the shared transport atomics
    /// under ONE lock acquisition (audit F-02). The data callback
    /// holds the same lock for its whole block and stores position
    /// inside it, so either the callback ran first (the flush then
    /// overwrites its store) or it runs after (it reads the new
    /// position) -- a callback queued on the lock can never store a
    /// stale-derived position/`ended` over this update after the
    /// engine has replied. Only the flush + atomic stores run under
    /// the lock; the reader wakeup is issued after dropping it. The
    /// A1 meter tap resets under the same lock (ring -> meter is the
    /// only lock order involving the tap; the callback publishes
    /// after dropping the ring guard, the UI takes the meter alone),
    /// so a queued callback can never publish pre-seek stats into
    /// the new generation's window. The T2854 loudness tap resets
    /// under the same lock too (ring -> mailbox): its generation bump
    /// makes the closure-local accumulator reset on its next block
    /// (synced inside the ring lock), and the mailbox clear drops
    /// already-completed pre-seek sub-blocks.
    fn flush_and_reposition(
        &self,
        at_frame: u64,
        generation: u64,
        position_frames: f64,
        shared: &SharedState,
    ) {
        {
            let mut guard = lock_mutex(&self.inner);
            guard.flush(at_frame, generation);
            shared.set_position_frames(position_frames);
            shared.ended.store(false, Ordering::SeqCst);
            shared.reset_preview_meter();
            shared.reset_loudness_for_flush();
        }
        self.space_available.notify_all();
    }
}

// ---------------------------------------------------------------------------
// Sample conversion (mirrors voiceover's per-format callback conversions,
// reversed: normalized f32 -> device sample type)
// ---------------------------------------------------------------------------

/// Convert a normalized float sample to a cpal device sample,
/// saturating exactly like `voiceover::f32_to_i16_pcm` for i16.
trait PreviewSampleConvert: Copy {
    fn from_normalized_f32(sample: f32) -> Self;
}

impl PreviewSampleConvert for f32 {
    fn from_normalized_f32(sample: f32) -> Self {
        normalize_f32_sample(sample)
    }
}

impl PreviewSampleConvert for f64 {
    fn from_normalized_f32(sample: f32) -> Self {
        normalize_f32_sample(sample) as f64
    }
}

impl PreviewSampleConvert for i8 {
    fn from_normalized_f32(sample: f32) -> Self {
        (normalize_f32_sample(sample) * 127.0).round().clamp(-128.0, 127.0) as i8
    }
}

impl PreviewSampleConvert for i16 {
    fn from_normalized_f32(sample: f32) -> Self {
        f32_to_i16_pcm(sample)
    }
}

impl PreviewSampleConvert for i32 {
    fn from_normalized_f32(sample: f32) -> Self {
        (normalize_f32_sample(sample) * 2147483647.0).round() as i32
    }
}

impl PreviewSampleConvert for i64 {
    fn from_normalized_f32(sample: f32) -> Self {
        (normalize_f32_sample(sample) as f64 * 9223372036854775807.0) as i64
    }
}

impl PreviewSampleConvert for u8 {
    fn from_normalized_f32(sample: f32) -> Self {
        ((normalize_f32_sample(sample) * 127.0).round() + 128.0).clamp(0.0, 255.0) as u8
    }
}

impl PreviewSampleConvert for u16 {
    fn from_normalized_f32(sample: f32) -> Self {
        let centered = (normalize_f32_sample(sample) * 32767.0).round() as i32 + 32768;
        centered.clamp(0, 65535) as u16
    }
}

impl PreviewSampleConvert for u32 {
    fn from_normalized_f32(sample: f32) -> Self {
        let centered =
            (normalize_f32_sample(sample) as f64 * 2147483647.0).round() as i64 + 2147483648;
        centered.clamp(0, 4294967295) as u32
    }
}

impl PreviewSampleConvert for u64 {
    fn from_normalized_f32(sample: f32) -> Self {
        let centered = normalize_f32_sample(sample) as f64 * 9223372036854775807.0
            + 9223372036854775808.0;
        centered.clamp(0.0, 18446744073709551615.0) as u64
    }
}

// ---------------------------------------------------------------------------
// Reader thread: owns the hound::WavReader, pushes generation-tagged
// blocks into the ring, repositions on Seek (reopen + discard samples
// to the target on this thread -- the portable fallback design 4.4
// sanctions if hound's seek surface is not frame-accurate).
// ---------------------------------------------------------------------------

/// Commands from the engine thread to the per-load reader thread.
enum ReaderCmd {
    Seek { frame: u64, generation: u64 },
    Stop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReaderKind {
    I16,
    F32,
}

trait WavSampleIn: Copy {
    fn wav_to_f32(self) -> f32;
}

impl WavSampleIn for i16 {
    fn wav_to_f32(self) -> f32 {
        self as f32 / 32768.0
    }
}

impl WavSampleIn for f32 {
    fn wav_to_f32(self) -> f32 {
        normalize_f32_sample(self)
    }
}

/// Open `path` and discard samples up to `target_frame` (sequential
/// scan on the reader thread; opens are the seek primitive). The
/// discard polls `stop_requested` so a shutdown mid-discard (a seek
/// to a late position in a huge file) aborts instead of trapping the
/// engine's reader join.
fn open_wav_discarding(
    path: &Path,
    target_frame: u64,
    stop_requested: &AtomicBool,
) -> Result<(hound::WavReader<std::io::BufReader<std::fs::File>>, usize, ReaderKind), String> {
    let mut reader = hound::WavReader::open(path)
        .map_err(|err| format!("failed to open preview audio {}: {err}", path.display()))?;
    let spec = reader.spec();
    if spec.channels == 0 {
        return Err(format!(
            "preview audio wav has no channels: {}",
            path.display()
        ));
    }
    let kind = match (spec.sample_format, spec.bits_per_sample) {
        (hound::SampleFormat::Int, 16) => ReaderKind::I16,
        (hound::SampleFormat::Float, 32) => ReaderKind::F32,
        (format, bits) => {
            return Err(format!(
                "unsupported preview audio wav format (format={format:?} bits_per_sample={bits}): {}",
                path.display()
            ));
        }
    };
    let channels = spec.channels as usize;
    let to_skip = target_frame.saturating_mul(channels as u64);
    let aborted = match kind {
        ReaderKind::I16 => discard_wav_samples_i16(&mut reader, to_skip, stop_requested),
        ReaderKind::F32 => discard_wav_samples_f32(&mut reader, to_skip, stop_requested),
    };
    if aborted {
        return Err("preview audio reader discard aborted".to_string());
    }
    Ok((reader, channels, kind))
}

// Per-format reader helpers via one macro body (the two supported
// sample types), generic over the reader's inner type: hound's
// `WavReader::open` yields `WavReader<BufReader<File>>`, while the
// `spec()`/`samples()` surface used here lives on
// `impl<R: Read> WavReader<R>` (hound 3.5.1; `Seek` is needed only
// for `seek()`), so the conservative `Read + Seek` bound below is
// satisfied by `BufReader<File>` and keeps the helpers usable with
// any seekable reader.
macro_rules! wav_reader_helpers {
    ($discard_name:ident, $read_name:ident, $ty:ty) => {
        /// Skip up to `count` samples; returns true when
        /// `stop_requested` aborted the scan (every 4096 samples).
        fn $discard_name<R: std::io::Read + std::io::Seek>(
            reader: &mut hound::WavReader<R>,
            mut count: u64,
            stop_requested: &AtomicBool,
        ) -> bool {
            let mut iter = reader.samples::<$ty>();
            let mut since_check: u32 = 0;
            while count > 0 {
                match iter.next() {
                    Some(Ok(_)) => {
                        count -= 1;
                        since_check += 1;
                        if since_check >= 4096 {
                            since_check = 0;
                            if stop_requested.load(Ordering::SeqCst) {
                                return true;
                            }
                        }
                    }
                    _ => break,
                }
            }
            false
        }

        /// Read up to `frames_wanted` complete stereo frames into
        /// `out` (interleaved, mono duplicated, channels past the
        /// first two skipped). Returns `(frames_read, ended)`; a
        /// frame cut short by EOF/error is discarded, reported via
        /// `ended`.
        fn $read_name<R: std::io::Read + std::io::Seek>(
            reader: &mut hound::WavReader<R>,
            channels: usize,
            frames_wanted: usize,
            out: &mut Vec<f32>,
        ) -> (usize, bool) {
            out.clear();
            let mut frames = 0usize;
            let mut ended = false;
            let mut iter = reader.samples::<$ty>();
            'frames: while frames < frames_wanted {
                let mut left = 0.0f32;
                let mut right = 0.0f32;
                for channel in 0..channels {
                    match iter.next() {
                        Some(Ok(sample)) => {
                            let value = sample.wav_to_f32();
                            if channel == 0 {
                                left = value;
                            } else if channel == 1 {
                                right = value;
                            }
                        }
                        Some(Err(_)) | None => {
                            ended = true;
                            break 'frames;
                        }
                    }
                }
                if channels == 1 {
                    right = left;
                }
                out.push(left);
                out.push(right);
                frames += 1;
            }
            (frames, ended)
        }
    };
}

wav_reader_helpers!(discard_wav_samples_i16, read_stereo_block_i16, i16);
wav_reader_helpers!(discard_wav_samples_f32, read_stereo_block_f32, f32);

fn run_reader_thread(
    path: PathBuf,
    ring: Arc<RingShared>,
    cmds: mpsc::Receiver<ReaderCmd>,
    initial_generation: u64,
    stop_requested: Arc<AtomicBool>,
) {
    let mut generation = initial_generation;
    let mut next_frame: u64 = 0;
    let mut reader_eof = false;
    let mut opened = open_wav_discarding(&path, 0, &stop_requested).ok();
    if opened.is_none() {
        lock_mutex(&ring.inner).set_eof(generation);
    }
    let mut block: Vec<f32> = Vec::with_capacity(READER_BLOCK_FRAMES * 2);

    'outer: loop {
        if stop_requested.load(Ordering::SeqCst) {
            return;
        }
        // Drain pending commands; the latest seek wins.
        let mut seek_request: Option<(u64, u64)> = None;
        loop {
            match cmds.try_recv() {
                Ok(ReaderCmd::Seek {
                    frame,
                    generation: gen,
                }) => seek_request = Some((frame, gen)),
                Ok(ReaderCmd::Stop) => return,
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => return,
            }
        }
        if let Some((frame, gen)) = seek_request {
            generation = gen;
            next_frame = frame;
            reader_eof = false;
            opened = open_wav_discarding(&path, frame, &stop_requested).ok();
            if opened.is_none() {
                lock_mutex(&ring.inner).set_eof(gen);
            }
            continue 'outer;
        }
        if opened.is_none() || reader_eof {
            std::thread::sleep(Duration::from_millis(10));
            continue 'outer;
        }

        // Wait (condvar, 20 ms timeout) until a full block fits.
        // Space only grows via the callback pruning consumed frames,
        // which notifies. Exactly one wait per pass, then yield to
        // the loop top to drain seek/stop commands -- waiting in a
        // longer inner loop would trap a full-ring reader (paused
        // playback fills the ring in ~2 s) past its Stop command and
        // hang the engine's reader join on unload/shutdown.
        let ready = {
            let mut guard = lock_mutex(&ring.inner);
            let mut ready = false;
            if guard.generation() == generation {
                let space = guard
                    .capacity_frames()
                    .saturating_sub(guard.available_frames());
                if space >= READER_BLOCK_FRAMES {
                    ready = true;
                } else {
                    guard = match ring
                        .space_available
                        .wait_timeout(guard, Duration::from_millis(20))
                    {
                        Ok((guard, _)) => guard,
                        Err(poisoned) => poisoned.into_inner().0,
                    };
                    if guard.generation() == generation {
                        let space = guard
                            .capacity_frames()
                            .saturating_sub(guard.available_frames());
                        if space >= READER_BLOCK_FRAMES {
                            ready = true;
                        }
                    }
                }
            }
            ready
        };
        if !ready {
            std::thread::sleep(Duration::from_millis(2));
            continue 'outer;
        }

        let (frames_read, ended) = match opened.as_mut() {
            Some((reader, channels, kind)) => match kind {
                ReaderKind::I16 => {
                    read_stereo_block_i16(reader, *channels, READER_BLOCK_FRAMES, &mut block)
                }
                ReaderKind::F32 => {
                    read_stereo_block_f32(reader, *channels, READER_BLOCK_FRAMES, &mut block)
                }
            },
            None => continue 'outer,
        };

        if frames_read == 0 {
            lock_mutex(&ring.inner).set_eof(generation);
            reader_eof = true;
            continue 'outer;
        }

        {
            let mut guard = lock_mutex(&ring.inner);
            if guard.generation() == generation {
                let accepted = guard.push(&block, generation);
                if accepted < frames_read {
                    // Unreachable behind the space pre-check (only the
                    // reader pushes, the callback only frees space);
                    // resync the window past the dropped tail rather
                    // than misaligning every later frame.
                    guard.flush(
                        next_frame.saturating_add(frames_read as u64),
                        generation,
                    );
                }
            }
            // Stale-generation blocks (a seek landed mid-read) are
            // discarded; the loop top applies the seek.
        }
        next_frame = next_frame.saturating_add(frames_read as u64);
        if ended {
            lock_mutex(&ring.inner).set_eof(generation);
            reader_eof = true;
        }
    }
}

// ---------------------------------------------------------------------------
// cpal output stream (engine thread owns it; callback renders)
// ---------------------------------------------------------------------------

/// Commands for the engine thread (the only thread allowed to touch
/// the `!Send` cpal stream). `play`/`seek`/`stop`/`shutdown` carry
/// one-shot replies (voiceover pattern); rate/volume travel as
/// atomic stores and `SetRate` only re-asserts the pause gate.
/// The load variants carry the requested output device name
/// (T2009; `None`/blank = system default, see
/// [`resolve_preview_device`]).
enum Cmd {
    Load {
        wav_path: PathBuf,
        owned_temp: bool,
        device_name: Option<String>,
    },
    LoadDecoded {
        source: PreviewAudioSource,
        device_name: Option<String>,
    },
    DecodeAndLoad {
        ffmpeg: PathBuf,
        source: PathBuf,
        device_name: Option<String>,
    },
    DecodeFailed { message: String },
    Play { reply: mpsc::Sender<Result<(), AudioPreviewError>> },
    Pause,
    Seek { frame: u64, reply: mpsc::Sender<()> },
    SetRate,
    Stop { reply: mpsc::Sender<()> },
    Unload,
    Shutdown { reply: mpsc::Sender<()> },
}

fn next_generation(current: u64) -> u64 {
    let next = current.wrapping_add(1);
    if next == 0 {
        1
    } else {
        next
    }
}

/// Stream-error text latched when the data callback's render panics
/// (audit F-04); the engine translates the slot into a
/// `PreviewAudioEvent::StreamError` + stream drop via `poll_events`.
const CALLBACK_PANIC_MESSAGE: &str = "preview audio render callback panicked";

/// Fill `data` with the format's silence sample (no allocation).
fn fill_silence<T>(data: &mut [T])
where
    T: PreviewSampleConvert,
{
    let silence = T::from_normalized_f32(0.0);
    for sample in data.iter_mut() {
        *sample = silence;
    }
}

/// Latch the first stream error into `slot` (audit F-05): check under
/// the lock, drop it, format the message unlocked, then re-lock and
/// insert only if still empty -- a concurrent first error wins the
/// race and the loser's formatted string is discarded. No formatting
/// or allocation runs under the slot lock, and a populated slot
/// costs one lock + check.
fn latch_stream_error_once<F>(slot: &Mutex<Option<String>>, format_message: F)
where
    F: FnOnce() -> String,
{
    {
        let guard = lock_mutex(slot);
        if guard.is_some() {
            return;
        }
    }
    let message = format_message();
    let mut guard = lock_mutex(slot);
    if guard.is_none() {
        *guard = Some(message);
    }
}

/// Run one device block's render under `catch_unwind` (audit F-04),
/// shared by every sample-format arm via `build_typed_output_stream`.
///
/// Normal path: no allocation and no work beyond the contained call
/// itself (`catch_unwind` is zero-cost when nothing panics -- the
/// ship profile is `panic = "unwind"`, unwinding metadata only).
/// On panic: fill the whole buffer with silence (partially rendered
/// samples must not leak), latch `failed`, and record
/// [`CALLBACK_PANIC_MESSAGE`] once in the stream-error slot (the
/// engine's existing `poll_events` path then emits `StreamError` and
/// drops the stream; a ring guard dropped by the unwind poisons the
/// ring mutex, which `lock_mutex` already recovers). The message
/// allocation happens only on that first panic, never per block.
/// Once latched, later blocks skip the render entirely and fill
/// silence, so a deterministic panic cannot spam the panic hook or
/// the error slot every block; the latch clears at the next stream
/// build (`build_typed_output_stream`).
pub(crate) fn guarded_render<T, F>(
    data: &mut [T],
    failed: &AtomicBool,
    stream_error_slot: &Mutex<Option<String>>,
    mut render: F,
) where
    T: PreviewSampleConvert,
    F: FnMut(&mut [T]),
{
    if failed.load(Ordering::SeqCst) {
        fill_silence(data);
        return;
    }
    let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        render(&mut *data);
    }))
    .is_err();
    if panicked {
        fill_silence(data);
        if !failed.swap(true, Ordering::SeqCst) {
            latch_stream_error_once(stream_error_slot, || {
                CALLBACK_PANIC_MESSAGE.to_string()
            });
        }
    }
}

/// Render one device block. The realtime contract: lock the ring,
/// interpolate, multiply the live volume, convert, advance the
/// position atomics -- no allocation, no I/O, no channel sends.
/// Paused / gated / ended renders silence without touching position.
/// A1 meter tap: post-volume `frame_stereo` peak/energy accumulate
/// in block-local scalars (a few flops per frame, no lock inside the
/// ring hold, no allocation) and publish once per block via
/// `SharedState::publish_meter_block` after the ring guard drops;
/// gated/paused/ended blocks publish nothing (the UI decays).
/// Loudness tap (T2854): the closure-local `loudness` accumulator
/// (built at `device_rate` in `build_typed_output_stream`) is fed the
/// same post-gain `frame_stereo` per frame — K-filter step + sumsq,
/// no lock/allocation inside the ring hold — and completed 100 ms
/// triples are staged in a fixed stack array (at most one per ~100 ms
/// of device audio; a block completing more than the array holds
/// counts the excess as dropped instead of allocating) and published
/// to the mailbox after the ring guard drops, generation-checked
/// inside the mailbox lock. Gated/paused blocks feed nothing (the
/// open sub-block freezes, exactly like an unfed `LoudnessMeter`);
/// underrun silence frames ARE fed (as-heard output). Callback cost:
/// ~20 flops/frame extra (4 biquads) + one atomic load per block +
/// one short mailbox lock per completed sub-block (~10 Hz), no
/// allocation, no I/O, no channel sends.
fn render_output_block<T>(
    data: &mut [T],
    ring: &RingShared,
    shared: &SharedState,
    loudness: &mut LoudnessSubblockAccumulator,
    channels: u16,
    device_rate: u32,
) where
    T: PreviewSampleConvert,
{
    let silence = T::from_normalized_f32(0.0);

    if !shared.playing.load(Ordering::SeqCst) || shared.ended.load(Ordering::SeqCst) {
        fill_silence(data);
        return;
    }
    let rate = shared.rate();
    let wav_rate = shared.wav_rate.load(Ordering::SeqCst);
    let step = output_step(rate, wav_rate, device_rate);
    if step == 0.0 {
        fill_silence(data);
        return;
    }
    let volume = shared.volume();
    let total = shared.total_frames.load(Ordering::SeqCst);
    let channel_count = if channels == 0 { 1usize } else { channels as usize };
    let frame_count = data.len() / channel_count;
    let mut underrun = false;
    // A1 tap locals (post-gain, block-local; published below).
    let mut tap_peak_l = 0.0f32;
    let mut tap_peak_r = 0.0f32;
    let mut tap_sum_sq_l = 0.0f64;
    let mut tap_sum_sq_r = 0.0f64;
    let mut tap_frames: u64 = 0;
    // T2854 staging for completed loudness sub-blocks (stack only).
    // 4 entries cover a >400 ms device block without overflow; excess
    // completions are counted in `loudness_dropped` below.
    let mut loudness_completed: [LoudnessSubblock; 4] = [(0.0, 0.0, 0); 4];
    let mut loudness_completed_len: usize = 0;
    let mut loudness_dropped: u64 = 0;
    let mut loudness_generation: u64 = 0;

    {
        let mut guard = lock_mutex(&ring.inner);
        // F-02 gate re-check: the gate was only sampled before the
        // lock, so a block queued here while stop/load closed it
        // (`playing` off / `ended` latched) must bail to silence
        // instead of advancing from a stale position. Drop the
        // guard before filling to keep the hold short.
        if !shared.playing.load(Ordering::SeqCst) || shared.ended.load(Ordering::SeqCst) {
            drop(guard);
            fill_silence(data);
            return;
        }
        let mut pos = shared.position_frames();
        if total > 0 && pos >= total as f64 {
            shared.set_position_frames(total as f64);
            shared.ended.store(true, Ordering::SeqCst);
            fill_silence(data);
            return;
        }
        let ring_end = guard
            .start_frame()
            .saturating_add(guard.available_frames() as u64);
        let eof = guard.is_eof();
        // T2854 generation anchor, inside the ring lock: a flush
        // either already bumped the generation (reset the closure
        // accumulator before feeding any new-generation frame) or
        // runs after this block (publish-time check rejects).
        loudness_generation = shared.loudness_generation();
        loudness.sync_generation(loudness_generation);
        for frame in 0..frame_count {
            if total > 0 && pos >= total as f64 {
                shared.ended.store(true, Ordering::SeqCst);
                for sample in data[frame * channel_count..].iter_mut() {
                    *sample = silence;
                }
                break;
            }
            if !eof && (pos as u64) >= ring_end {
                underrun = true;
            }
            let (left, right) = guard.sample_at(pos);
            let frame_stereo = (left * volume, right * volume);
            // A1 tap, AFTER master gain: stereo programme output as
            // heard (device channel mapping below is presentation).
            tap_peak_l = tap_peak_l.max(frame_stereo.0.abs());
            tap_peak_r = tap_peak_r.max(frame_stereo.1.abs());
            tap_sum_sq_l += frame_stereo.0 as f64 * frame_stereo.0 as f64;
            tap_sum_sq_r += frame_stereo.1 as f64 * frame_stereo.1 as f64;
            tap_frames += 1;
            // T2854 loudness tap, AFTER master gain (same frame).
            if let Some(subblock) = loudness.process_frame(frame_stereo.0, frame_stereo.1) {
                if loudness_completed_len < loudness_completed.len() {
                    loudness_completed[loudness_completed_len] = subblock;
                    loudness_completed_len += 1;
                } else {
                    loudness_dropped = loudness_dropped.saturating_add(1);
                }
            }
            for channel in 0..channel_count {
                let index = frame * channel_count + channel;
                data[index] = T::from_normalized_f32(map_stereo_to_channel(
                    frame_stereo,
                    channels,
                    channel as u16,
                ));
            }
            pos += step;
        }
        // Trailing partial-channel samples (data len not a multiple
        // of the channel count) stay silent.
        for sample in data[frame_count * channel_count..].iter_mut() {
            *sample = silence;
        }
        if total > 0 && pos > total as f64 {
            pos = total as f64;
            shared.ended.store(true, Ordering::SeqCst);
        }
        shared.set_position_frames(pos);
        guard.prune_before(pos.floor() as u64);
    }
    ring.space_available.notify_all();
    // A1: publish once per rendered block (scalar stats only; the
    // one short meter lock mirrors voiceover's RMS-store publish).
    // Blocks that broke out at the end-of-source mid-loop publish
    // the frames actually rendered; early-outs never reach here.
    if tap_frames > 0 {
        shared.publish_meter_block(
            tap_peak_l,
            tap_peak_r,
            tap_sum_sq_l,
            tap_sum_sq_r,
            tap_frames,
        );
    }
    // T2854: publish completed sub-blocks once per block, after the
    // ring guard dropped (mailbox lock only; generation-checked
    // inside it). Early-outs above never fed the accumulator, so
    // they reach here with nothing staged.
    if loudness_completed_len > 0 || loudness_dropped > 0 {
        shared.publish_loudness_subblocks(
            loudness_generation,
            &loudness_completed[..loudness_completed_len],
            loudness_dropped,
        );
    }
    if underrun {
        shared.underruns.fetch_add(1, Ordering::SeqCst);
    }
}

/// Build one typed output stream. The data callback renders from the
/// ring through [`guarded_render`] (see [`render_output_block`]); the
/// error callback keeps the first stream error in the shared slot for
/// the engine to poll, formatting outside the slot lock (audit F-05).
fn build_typed_output_stream<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    ring: Arc<RingShared>,
    shared: Arc<SharedState>,
) -> Result<cpal::Stream, AudioPreviewError>
where
    T: PreviewSampleConvert + cpal::SizedSample,
{
    let channels = config.channels;
    let device_rate = config.sample_rate.0;
    // F-04: fresh stream, fresh one-shot panic latch. Only reached
    // when no stream exists (`EngineState::ensure_stream`), so no
    // live callback can race this reset.
    shared.callback_failed.store(false, Ordering::SeqCst);
    // T2854: closure-local K-filter accumulator at the device rate
    // (fresh per stream build = fresh filter state; generation sync
    // in the callback handles seek/load/stop resets thereafter).
    // Record the rate for the handle so the app can size its meter.
    shared.loudness_rate.store(device_rate, Ordering::SeqCst);
    let mut loudness_acc = LoudnessSubblockAccumulator::new(device_rate);
    let ring_cb = ring.clone();
    let shared_cb = shared.clone();
    let stream_error_slot = shared.stream_error_slot.clone();
    let stream = device
        .build_output_stream(
            config,
            move |data: &mut [T], _info: &cpal::OutputCallbackInfo| {
                guarded_render::<T, _>(
                    data,
                    &shared_cb.callback_failed,
                    &shared_cb.stream_error_slot,
                    |data| {
                        render_output_block::<T>(
                            data,
                            &ring_cb,
                            &shared_cb,
                            &mut loudness_acc,
                            channels,
                            device_rate,
                        )
                    },
                );
            },
            move |error: cpal::StreamError| {
                // F-05: format outside the slot lock (double-checked).
                latch_stream_error_once(&stream_error_slot, || error.to_string());
            },
            None,
        )
        .map_err(|error| AudioPreviewError::Stream(error.to_string()))?;
    Ok(stream)
}

/// Dispatch on the device's sample format (0.15's enum is
/// `#[non_exhaustive]`; unknown formats are an honest
/// `UnsupportedConfig`, never a panic). Mirrors voiceover's
/// `build_stream_for_format`.
fn build_stream_for_format(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    sample_format: cpal::SampleFormat,
    ring: Arc<RingShared>,
    shared: Arc<SharedState>,
) -> Result<cpal::Stream, AudioPreviewError> {
    match sample_format {
        cpal::SampleFormat::F32 => {
            build_typed_output_stream::<f32>(device, config, ring, shared)
        }
        cpal::SampleFormat::F64 => {
            build_typed_output_stream::<f64>(device, config, ring, shared)
        }
        cpal::SampleFormat::I8 => {
            build_typed_output_stream::<i8>(device, config, ring, shared)
        }
        cpal::SampleFormat::I16 => {
            build_typed_output_stream::<i16>(device, config, ring, shared)
        }
        cpal::SampleFormat::I32 => {
            build_typed_output_stream::<i32>(device, config, ring, shared)
        }
        cpal::SampleFormat::I64 => {
            build_typed_output_stream::<i64>(device, config, ring, shared)
        }
        cpal::SampleFormat::U8 => {
            build_typed_output_stream::<u8>(device, config, ring, shared)
        }
        cpal::SampleFormat::U16 => {
            build_typed_output_stream::<u16>(device, config, ring, shared)
        }
        cpal::SampleFormat::U32 => {
            build_typed_output_stream::<u32>(device, config, ring, shared)
        }
        cpal::SampleFormat::U64 => {
            build_typed_output_stream::<u64>(device, config, ring, shared)
        }
        other => Err(AudioPreviewError::UnsupportedConfig(format!(
            "unsupported audio sample format {other:?}"
        ))),
    }
}

/// Probe the requested output device and build (but do not play) an
/// output stream at its default config -- the voiceover
/// `build_and_play_input_stream` shape, minus the play (the software
/// gate owns pause; the stream is played once the session plays).
/// `device_name` `None`/blank keeps the pre-existing default-device
/// probe below byte-for-byte; a non-blank name resolves via
/// [`resolve_preview_device`] and builds on that device instead
/// (T2009), so an unknown named device fails here as
/// `NoDevice(..)` and surfaces through `ensure_stream`'s existing
/// `StreamError` reporting. Runs on the engine thread.
fn build_preview_output_stream(
    ring: Arc<RingShared>,
    shared: Arc<SharedState>,
    device_name: Option<&str>,
) -> Result<cpal::Stream, AudioPreviewError> {
    let device = match resolve_preview_device(device_name) {
        Ok(Some(device)) => device,
        Ok(None) => {
            if cpal::available_hosts().is_empty() {
                return Err(AudioPreviewError::NoDevice(
                    "no audio host is available on this platform".to_string(),
                ));
            }
            let host = cpal::default_host();
            host.default_output_device().ok_or_else(|| {
                AudioPreviewError::NoDevice("no output device".to_string())
            })?
        }
        Err(message) => return Err(AudioPreviewError::NoDevice(message)),
    };
    let supported = device
        .default_output_config()
        .map_err(|error| AudioPreviewError::UnsupportedConfig(error.to_string()))?;
    let config = supported.config();
    if config.sample_rate.0 == 0 || config.channels == 0 {
        return Err(AudioPreviewError::UnsupportedConfig(format!(
            "audio device reported an invalid stream config ({} Hz, {} channels)",
            config.sample_rate.0, config.channels
        )));
    }
    if let Ok(name) = device.name() {
        let trimmed = name.trim();
        if !trimmed.is_empty() {
            *lock_mutex(&shared.device_name) = Some(trimmed.to_string());
        }
    }
    build_stream_for_format(&device, &config, supported.sample_format(), ring, shared)
}

// ---------------------------------------------------------------------------
// Decode worker (blocking ffmpeg decode off every other thread)
// ---------------------------------------------------------------------------

fn run_decode_worker(
    ffmpeg: PathBuf,
    source: PathBuf,
    cmd_tx: mpsc::Sender<Cmd>,
    device_name: Option<String>,
) {
    let temp = preview_temp_wav_path();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        decode_preview_wav(&ffmpeg, &source, &temp)
    }));
    match result {
        Ok(Ok(decoded)) => {
            let _ = cmd_tx.send(Cmd::LoadDecoded {
                source: decoded,
                device_name,
            });
        }
        Ok(Err(message)) => {
            let _ = std::fs::remove_file(&temp);
            let _ = cmd_tx.send(Cmd::DecodeFailed { message });
        }
        Err(_) => {
            let _ = std::fs::remove_file(&temp);
            let _ = cmd_tx.send(Cmd::DecodeFailed {
                message: "preview audio decode worker panicked".to_string(),
            });
        }
    }
}

// ---------------------------------------------------------------------------
// Engine thread state: owns the cpal stream + reader lifecycle.
// ---------------------------------------------------------------------------

struct CurrentSource {
    source: PreviewAudioSource,
    owned_temp: bool,
}

struct EngineState {
    stream: Option<cpal::Stream>,
    stream_started: bool,
    reader_cmd_tx: Option<mpsc::Sender<ReaderCmd>>,
    reader_stop: Option<Arc<AtomicBool>>,
    reader_handle: Option<std::thread::JoinHandle<()>>,
    current: Option<CurrentSource>,
    generation: u64,
    // T2009: normalized requested output device name from the last
    // successful load (`None` = system default); sticky across
    // stream-loss rebuilds in `ensure_stream` until the next load
    // replaces it.
    device_name: Option<String>,
    finished_emitted: bool,
    ring: Arc<RingShared>,
    shared: Arc<SharedState>,
    events: mpsc::Sender<PreviewAudioEvent>,
    cmd_tx: mpsc::Sender<Cmd>,
}

impl EngineState {
    fn new(
        ring: Arc<RingShared>,
        shared: Arc<SharedState>,
        events: mpsc::Sender<PreviewAudioEvent>,
        cmd_tx: mpsc::Sender<Cmd>,
    ) -> Self {
        Self {
            stream: None,
            stream_started: false,
            reader_cmd_tx: None,
            reader_stop: None,
            reader_handle: None,
            current: None,
            generation: 0,
            device_name: None,
            finished_emitted: false,
            ring,
            shared,
            events,
            cmd_tx,
        }
    }

    /// Poll the callback-side slots between commands: a latched
    /// stream error (device lost mid-play) drops the stream so the
    /// next play rebuilds once, and the ended flag emits `Finished`
    /// once per generation. Both events latch a status error/gate.
    fn poll_events(&mut self) {
        let message = {
            let mut slot = lock_mutex(&self.shared.stream_error_slot);
            slot.take()
        };
        if let Some(message) = message {
            self.shared.playing.store(false, Ordering::SeqCst);
            self.shared.set_last_error(Some(message.clone()));
            let _ = self.events.send(PreviewAudioEvent::StreamError(message));
            self.stream.take();
            self.stream_started = false;
        }
        if self.current.is_some()
            && self.shared.loaded.load(Ordering::SeqCst)
            && self.shared.ended.load(Ordering::SeqCst)
            && !self.finished_emitted
        {
            self.finished_emitted = true;
            self.shared.playing.store(false, Ordering::SeqCst);
            let _ = self.events.send(PreviewAudioEvent::Finished);
        }
    }

    fn stop_reader(&mut self) {
        // The flag aborts a mid-discard seek scan; the command stops
        // every other wait. Both precede the join.
        if let Some(flag) = self.reader_stop.take() {
            flag.store(true, Ordering::SeqCst);
        }
        if let Some(tx) = self.reader_cmd_tx.take() {
            let _ = tx.send(ReaderCmd::Stop);
        }
        if let Some(handle) = self.reader_handle.take() {
            let _ = handle.join();
        }
    }

    /// Best-effort stream pause (the software gate already guarantees
    /// silence; pause is only a device-relief measure here).
    fn pause_stream_best_effort(&mut self) {
        if self.stream_started {
            if let Some(stream) = self.stream.as_ref() {
                let _ = stream.pause();
            }
            self.stream_started = false;
        }
    }

    /// Stop the reader (joined first, so its last ring access is
    /// done), delete the owned temp if any, and reset every
    /// source-scoped shared field. The built stream is kept for the
    /// next load unless `clear_error` callers drop it themselves.
    fn clear_source_state(&mut self, clear_error: bool) {
        self.shared.playing.store(false, Ordering::SeqCst);
        self.stop_reader();
        if let Some(current) = self.current.take() {
            if current.owned_temp {
                let _ = std::fs::remove_file(&current.source.wav_path);
            }
        }
        self.shared.loaded.store(false, Ordering::SeqCst);
        self.shared.total_frames.store(0, Ordering::SeqCst);
        self.shared.wav_rate.store(0, Ordering::SeqCst);
        self.shared.set_position_frames(0.0);
        self.shared.ended.store(false, Ordering::SeqCst);
        self.finished_emitted = false;
        if clear_error {
            self.shared.set_last_error(None);
        }
    }

    fn fail_load(&mut self, message: String) {
        self.clear_source_state(false);
        self.shared.set_last_error(Some(message.clone()));
        let _ = self.events.send(PreviewAudioEvent::EngineError(message));
    }

    fn bump_generation(&mut self) {
        self.generation = next_generation(self.generation);
    }

    /// Validate `path` (before any cpal work, so a missing/corrupt
    /// file is a deterministic `EngineError` on device-less runners),
    /// swap it in, spawn its reader, emit `Loaded`, then build the
    /// output stream if needed (a device failure latches a
    /// `StreamError` + status but keeps the source loaded).
    /// `device_name` is the requested output device (T2009;
    /// `None`/blank = system default) applied to that build.
    fn load_from_path(&mut self, path: PathBuf, owned_temp: bool, device_name: Option<String>) {
        self.shared.playing.store(false, Ordering::SeqCst);
        self.clear_source_state(false);
        self.bump_generation();
        let generation = self.generation;
        self.ring.flush_and_reposition(0, generation, 0.0, &self.shared);

        let source = match validate_wav_source(&path) {
            Ok(source) => source,
            Err(message) => {
                self.fail_load(message);
                return;
            }
        };

        self.shared.loaded.store(true, Ordering::SeqCst);
        self.shared
            .total_frames
            .store(source.total_frames, Ordering::SeqCst);
        self.shared
            .wav_rate
            .store(source.sample_rate, Ordering::SeqCst);
        self.shared.underruns.store(0, Ordering::SeqCst);
        self.shared.set_last_error(None);
        self.current = Some(CurrentSource {
            source: source.clone(),
            owned_temp,
        });

        let (reader_tx, reader_rx) = mpsc::channel::<ReaderCmd>();
        let ring_clone = self.ring.clone();
        let reader_path = source.wav_path.clone();
        let stop_flag = Arc::new(AtomicBool::new(false));
        let thread_stop_flag = stop_flag.clone();
        let spawned = std::thread::Builder::new()
            .name("openreel-preview-audio-reader".to_string())
            .spawn(move || {
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                    run_reader_thread(
                        reader_path,
                        ring_clone,
                        reader_rx,
                        generation,
                        thread_stop_flag,
                    )
                }));
            });
        match spawned {
            Ok(handle) => {
                self.reader_cmd_tx = Some(reader_tx);
                self.reader_stop = Some(stop_flag);
                self.reader_handle = Some(handle);
            }
            Err(error) => {
                self.fail_load(format!(
                    "failed to start preview audio reader: {error}"
                ));
                return;
            }
        }

        let _ = self.events.send(PreviewAudioEvent::Loaded {
            frames: source.total_frames,
            duration_sec: source.duration_sec,
        });
        // T2009: apply this load's requested device (normalized;
        // `None`/blank = system default). A change drops the stream
        // built on the previous device so `ensure_stream` rebuilds
        // on the new one; the same name keeps the live stream.
        let device_name = device_name.and_then(|name| trimmed_nonempty(&name));
        if self.device_name != device_name {
            self.device_name = device_name;
            self.stream.take();
            self.stream_started = false;
        }
        if self.stream.is_none() {
            let _ = self.ensure_stream();
        }
    }

    /// Build the output stream when absent; failures latch the
    /// status error and emit `StreamError` (the caller still gets
    /// the typed error back where it has a reply channel).
    fn ensure_stream(&mut self) -> Result<(), AudioPreviewError> {
        if self.stream.is_some() {
            return Ok(());
        }
        let device_name = self.device_name.clone();
        match build_preview_output_stream(
            self.ring.clone(),
            self.shared.clone(),
            device_name.as_deref(),
        ) {
            Ok(stream) => {
                self.stream = Some(stream);
                self.stream_started = false;
                Ok(())
            }
            Err(error) => {
                let message = error.to_string();
                self.shared.set_last_error(Some(message.clone()));
                let _ = self.events.send(PreviewAudioEvent::StreamError(message));
                Err(error)
            }
        }
    }

    fn handle_play(&mut self) -> Result<(), AudioPreviewError> {
        let total = match self.current.as_ref() {
            Some(current) => current.source.total_frames,
            None => {
                self.shared.playing.store(false, Ordering::SeqCst);
                return Err(AudioPreviewError::InvalidSource(
                    "no preview audio loaded".to_string(),
                ));
            }
        };
        if total > 0 && self.shared.position_frames() >= total as f64 {
            self.shared.set_position_frames(total as f64);
            self.shared.ended.store(true, Ordering::SeqCst);
            if !self.finished_emitted {
                self.finished_emitted = true;
                let _ = self.events.send(PreviewAudioEvent::Finished);
            }
            self.shared.playing.store(false, Ordering::SeqCst);
            return Ok(());
        }
        self.ensure_stream()?;
        if !self.stream_started {
            let played = match self.stream.as_ref() {
                Some(stream) => stream
                    .play()
                    .map_err(|error| AudioPreviewError::Stream(error.to_string())),
                None => Err(AudioPreviewError::Stream(
                    "preview audio stream is unavailable".to_string(),
                )),
            };
            if let Err(error) = played {
                let message = error.to_string();
                self.shared.playing.store(false, Ordering::SeqCst);
                self.shared.set_last_error(Some(message.clone()));
                let _ = self.events.send(PreviewAudioEvent::StreamError(message));
                self.stream.take();
                self.stream_started = false;
                return Err(error);
            }
            self.stream_started = true;
        }
        self.shared.set_last_error(None);
        // Rate 0 (incl. reverse, sanitized to 0) keeps the gate off:
        // the stream runs silent, exactly the paused special case.
        let playing = self.shared.rate() > 0.0;
        self.shared.playing.store(playing, Ordering::SeqCst);
        Ok(())
    }

    fn handle_seek(&mut self, frame_raw: u64) {
        let total = match self.current.as_ref() {
            Some(current) => current.source.total_frames,
            None => {
                self.shared.set_position_frames(0.0);
                self.shared.ended.store(false, Ordering::SeqCst);
                return;
            }
        };
        let frame = frame_raw.min(total);
        self.bump_generation();
        let generation = self.generation;
        // F-02: flush + position + ended under ONE ring-lock
        // acquisition (see `RingShared::flush_and_reposition`); a
        // callback queued on the lock cannot overwrite this seek
        // with a stale-derived position after the reply is sent.
        self.ring.flush_and_reposition(frame, generation, frame as f64, &self.shared);
        self.finished_emitted = false;
        if let Some(tx) = self.reader_cmd_tx.as_ref() {
            let _ = tx.send(ReaderCmd::Seek {
                frame,
                generation,
            });
        }
    }

    fn handle_stop(&mut self) {
        self.shared.playing.store(false, Ordering::SeqCst);
        self.bump_generation();
        let generation = self.generation;
        self.ring.flush_and_reposition(0, generation, 0.0, &self.shared);
        self.finished_emitted = false;
        if let Some(tx) = self.reader_cmd_tx.as_ref() {
            let _ = tx.send(ReaderCmd::Seek {
                frame: 0,
                generation,
            });
        }
        self.pause_stream_best_effort();
    }

    fn handle_unload(&mut self) {
        self.pause_stream_best_effort();
        self.clear_source_state(true);
        self.bump_generation();
        let generation = self.generation;
        self.ring.flush_and_reposition(0, generation, 0.0, &self.shared);
    }

    fn handle_decode_and_load(
        &mut self,
        ffmpeg: PathBuf,
        source: PathBuf,
        device_name: Option<String>,
    ) {
        let cmd_tx = self.cmd_tx.clone();
        let spawned = std::thread::Builder::new()
            .name("openreel-preview-audio-decode".to_string())
            .spawn(move || run_decode_worker(ffmpeg, source, cmd_tx, device_name));
        if let Err(error) = spawned {
            self.fail_load(format!("failed to start preview audio decode: {error}"));
        }
    }

    fn cleanup(&mut self) {
        self.shared.playing.store(false, Ordering::SeqCst);
        self.pause_stream_best_effort();
        self.stop_reader();
        if let Some(current) = self.current.take() {
            if current.owned_temp {
                let _ = std::fs::remove_file(&current.source.wav_path);
            }
        }
        self.stream.take();
        self.stream_started = false;
    }

    fn run(&mut self, cmds: mpsc::Receiver<Cmd>) {
        loop {
            self.poll_events();
            let cmd = match cmds.recv_timeout(Duration::from_millis(50)) {
                Ok(cmd) => cmd,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            };
            match cmd {
                Cmd::Load {
                    wav_path,
                    owned_temp,
                    device_name,
                } => self.load_from_path(wav_path, owned_temp, device_name),
                Cmd::LoadDecoded {
                    source,
                    device_name,
                } => self.load_from_path(source.wav_path, true, device_name),
                Cmd::DecodeAndLoad {
                    ffmpeg,
                    source,
                    device_name,
                } => self.handle_decode_and_load(ffmpeg, source, device_name),
                Cmd::DecodeFailed { message } => self.fail_load(message),
                Cmd::Play { reply } => {
                    let result = self.handle_play();
                    let _ = reply.send(result);
                }
                Cmd::Pause => {
                    self.shared.playing.store(false, Ordering::SeqCst);
                }
                Cmd::Seek { frame, reply } => {
                    self.handle_seek(frame);
                    let _ = reply.send(());
                }
                Cmd::SetRate => {
                    if self.shared.rate() == 0.0 {
                        self.shared.playing.store(false, Ordering::SeqCst);
                    }
                }
                Cmd::Stop { reply } => {
                    self.handle_stop();
                    let _ = reply.send(());
                }
                Cmd::Unload => self.handle_unload(),
                Cmd::Shutdown { reply } => {
                    self.cleanup();
                    let _ = reply.send(());
                    break;
                }
            }
        }
        self.cleanup();
    }
}

// ---------------------------------------------------------------------------
// Handle (UI-thread owned, Send)
// ---------------------------------------------------------------------------

/// UI-thread handle for the preview-audio engine. Construction is
/// lazy and infallible (the engine/reader/decode threads and the
/// output device all probe on first use, mirroring
/// `voiceover::CpalCaptureBackend`); failures surface as typed
/// `play` errors, [`PreviewAudioEvent`]s, and `status_text()` --
/// never panics.
///
/// Method contract (task/design reconciliation):
/// - `load_source` / `load_wav` / `load` are fire-and-forget: the
///   outcome arrives as a `Loaded`/`EngineError` event.
/// - `play` is synchronous (the engine replies with the typed
///   result); commands still queue in order behind a pending load,
///   so `load_wav(..); play()` works without waiting for `Loaded`.
/// - `seek`/`stop` wait for the engine reply, so `position_sec()` is
///   authoritative on return; with no source they pin position 0
///   and leave playback paused.
/// - `set_rate`/`set_volume` are atomic stores (rate also latches
///   the reverse flag and drops the gate at rate 0).
pub struct AudioPreviewHandle {
    cmd_tx: Option<mpsc::Sender<Cmd>>,
    engine_handle: Option<std::thread::JoinHandle<()>>,
    events_tx: mpsc::Sender<PreviewAudioEvent>,
    events_rx: mpsc::Receiver<PreviewAudioEvent>,
    shared: Arc<SharedState>,
    ring: Arc<RingShared>,
}

/// Design-sketch name for [`AudioPreviewHandle`].
pub type PreviewAudioHandle = AudioPreviewHandle;

impl Default for AudioPreviewHandle {
    fn default() -> Self {
        Self::new()
    }
}

impl AudioPreviewHandle {
    /// Handle with no threads or device probed yet (design deviation:
    /// the sketch's `new() -> Result` spawning eagerly becomes the
    /// voiceover-style lazy `new()`; use [`Self::try_new`] for the
    /// eager variant).
    pub fn new() -> Self {
        let (events_tx, events_rx) = mpsc::channel::<PreviewAudioEvent>();
        Self {
            cmd_tx: None,
            engine_handle: None,
            events_tx,
            events_rx,
            shared: Arc::new(SharedState::new()),
            ring: Arc::new(RingShared::new(ring_capacity_frames(PREVIEW_SAMPLE_RATE_HZ))),
        }
    }

    /// Eagerly spawn the engine thread; `Err(Spawn(..))` when the OS
    /// refuses. The output device is still probed lazily at load.
    pub fn try_new() -> Result<Self, AudioPreviewError> {
        let mut handle = Self::new();
        handle.ensure_engine()?;
        Ok(handle)
    }

    fn ensure_engine(&mut self) -> Result<(), AudioPreviewError> {
        if self.cmd_tx.is_some() {
            return Ok(());
        }
        let (tx, rx) = mpsc::channel::<Cmd>();
        let engine_tx = tx.clone();
        let events_tx = self.events_tx.clone();
        let ring = self.ring.clone();
        let shared = self.shared.clone();
        let spawned = std::thread::Builder::new()
            .name("openreel-preview-audio".to_string())
            .spawn(move || {
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                    let mut state = EngineState::new(ring, shared, events_tx, engine_tx);
                    state.run(rx);
                }));
            });
        match spawned {
            Ok(handle) => {
                self.cmd_tx = Some(tx);
                self.engine_handle = Some(handle);
                Ok(())
            }
            Err(error) => Err(AudioPreviewError::Spawn(error.to_string())),
        }
    }

    /// Record an engine failure for the `()`-returning surfaces
    /// (`seek`/`stop`, audit F-03): latch it in the status error slot
    /// and queue an `EngineError` event for [`Self::drain_events`].
    /// (Spawn refusals on the async load paths use the same shape.)
    fn note_engine_error(&self, message: String) {
        self.shared.set_last_error(Some(message.clone()));
        let _ = self.events_tx.send(PreviewAudioEvent::EngineError(message));
    }

    /// Ensure the engine exists, reporting a spawn refusal as an
    /// `EngineError` event + latched status (load paths are async).
    fn ensure_engine_or_event(&mut self) -> bool {
        match self.ensure_engine() {
            Ok(()) => true,
            Err(error) => {
                self.note_engine_error(error.to_string());
                false
            }
        }
    }

    /// Decode `source` with `ffmpeg` to a 48 kHz stereo temp WAV on a
    /// worker thread, then load it (owned temp). Completion arrives
    /// as `Loaded`; any failure as `EngineError` -- both via
    /// [`Self::drain_events`]. Never blocks the caller on the decode.
    pub fn load_source(&mut self, ffmpeg: &Path, source: &Path) {
        self.load_source_with_device(ffmpeg, source, None);
    }

    /// Like [`Self::load_source`], but the preview stream is built
    /// on the output device named by `device_name` (T2009;
    /// `None`/blank = system default, unchanged). An unknown named
    /// device surfaces as a `StreamError` event after `Loaded`;
    /// the source stays loaded.
    pub fn load_source_with_device(
        &mut self,
        ffmpeg: &Path,
        source: &Path,
        device_name: Option<&str>,
    ) {
        if !self.ensure_engine_or_event() {
            return;
        }
        if let Some(tx) = self.cmd_tx.clone() {
            let _ = tx.send(Cmd::DecodeAndLoad {
                ffmpeg: ffmpeg.to_path_buf(),
                source: source.to_path_buf(),
                device_name: device_name.map(|name| name.to_string()),
            });
        }
    }

    /// Load a pre-decoded WAV directly (the caller's file is never
    /// deleted). Validation happens on the engine thread before any
    /// device work, so a missing/corrupt file is a deterministic
    /// `EngineError` event; success arrives as `Loaded`.
    pub fn load_wav(&mut self, path: impl AsRef<Path>) {
        self.load_wav_with_device(path, None);
    }

    /// Like [`Self::load_wav`], but the preview stream is built on
    /// the output device named by `device_name` (T2009; `None`/blank
    /// = system default, unchanged). An unknown named device
    /// surfaces as a `StreamError` event after `Loaded`; the source
    /// stays loaded.
    pub fn load_wav_with_device(&mut self, path: impl AsRef<Path>, device_name: Option<&str>) {
        if !self.ensure_engine_or_event() {
            return;
        }
        if let Some(tx) = self.cmd_tx.clone() {
            let _ = tx.send(Cmd::Load {
                wav_path: path.as_ref().to_path_buf(),
                owned_temp: false,
                device_name: device_name.map(|name| name.to_string()),
            });
        }
    }

    /// Load an already-validated [`PreviewAudioSource`] (design
    /// sketch entry point). The source is treated as an owned temp:
    /// deleted on unload/replace/shutdown.
    pub fn load(&mut self, source: PreviewAudioSource) {
        self.load_with_device(source, None);
    }

    /// Like [`Self::load`], but the preview stream is built on the
    /// output device named by `device_name` (T2009; `None`/blank =
    /// system default, unchanged). An unknown named device surfaces
    /// as a `StreamError` event after `Loaded`; the source stays
    /// loaded.
    pub fn load_with_device(&mut self, source: PreviewAudioSource, device_name: Option<&str>) {
        if !self.ensure_engine_or_event() {
            return;
        }
        if let Some(tx) = self.cmd_tx.clone() {
            let _ = tx.send(Cmd::LoadDecoded {
                source,
                device_name: device_name.map(|name| name.to_string()),
            });
        }
    }

    /// Stop playback, join the reader, delete the owned temp (if
    /// any), and clear the loaded state + latched error. The engine
    /// thread and built stream stay alive for the next load.
    pub fn unload(&mut self) {
        self.shared.playing.store(false, Ordering::SeqCst);
        if let Some(tx) = self.cmd_tx.clone() {
            let _ = tx.send(Cmd::Unload);
        } else {
            self.shared.loaded.store(false, Ordering::SeqCst);
            self.shared.total_frames.store(0, Ordering::SeqCst);
            self.shared.set_position_frames(0.0);
            self.shared.set_last_error(None);
        }
    }

    /// Start (or resume) playback from the current position, building
    /// the output stream on first use / retrying it after a device
    /// loss. `Err(InvalidSource)` with no source loaded, `Err(..)`
    /// on device/stream failure (also emitted as an event); rate 0
    /// (incl. reverse) succeeds but keeps the gate off.
    pub fn play(&mut self) -> Result<(), AudioPreviewError> {
        self.ensure_engine()?;
        if let Some(tx) = self.cmd_tx.clone() {
            let (reply_tx, reply_rx) = mpsc::channel();
            tx.send(Cmd::Play { reply: reply_tx })
                .map_err(|_| {
                    AudioPreviewError::Stream(
                        "preview audio engine is unavailable".to_string(),
                    )
                })?;
            // F-03: bounded wait -- a reply queued behind a slow
            // load/device probe must not freeze the UI thread
            // forever. Timeout/disconnect surface as the typed
            // `Stream` error (timeout named via `engine_reply_failure`).
            match reply_rx.recv_timeout(REPLY_TIMEOUT) {
                Ok(result) => return result,
                Err(err) => {
                    self.shared.playing.store(false, Ordering::SeqCst);
                    return Err(AudioPreviewError::Stream(engine_reply_failure("play", &err)));
                }
            }
        }
        self.shared.playing.store(false, Ordering::SeqCst);
        Err(AudioPreviewError::Spawn(
            "preview audio engine is unavailable".to_string(),
        ))
    }

    /// Seek to `sec` (clamped to the loaded duration) and play --
    /// the design's paused-to-playing `PlayAt` as one caller step.
    pub fn play_at(&mut self, sec: f64) -> Result<(), AudioPreviewError> {
        self.seek(sec);
        self.play()
    }

    /// Software-gate pause: instant, before any thread hop. The
    /// position is preserved; the stream keeps running silent.
    pub fn pause(&mut self) {
        self.shared.playing.store(false, Ordering::SeqCst);
        if let Some(tx) = self.cmd_tx.clone() {
            let _ = tx.send(Cmd::Pause);
        }
    }

    /// Seek to `sec`, clamped into the loaded source; preserves the
    /// playing gate (while paused the position moves silently, while
    /// playing the ring flushes and refills). With no source the
    /// position stays 0. Waits (bounded by [`REPLY_TIMEOUT`], audit
    /// F-03) for the engine to apply the flush so
    /// [`Self::position_sec`] is current on return; a timeout is
    /// recorded as an `EngineError` event (see [`Self::drain_events`]).
    pub fn seek(&mut self, sec: f64) {
        if !self.shared.loaded.load(Ordering::SeqCst) {
            self.shared.set_position_frames(0.0);
            self.shared.ended.store(false, Ordering::SeqCst);
            return;
        }
        let frame = seek_target_frame(
            sec,
            self.shared.wav_rate.load(Ordering::SeqCst),
            self.shared.total_frames.load(Ordering::SeqCst),
        );
        self.shared.ended.store(false, Ordering::SeqCst);
        if self.ensure_engine().is_err() {
            self.shared.set_position_frames(frame as f64);
            return;
        }
        if let Some(tx) = self.cmd_tx.clone() {
            let (reply_tx, reply_rx) = mpsc::channel();
            if tx.send(Cmd::Seek { frame, reply: reply_tx }).is_ok() {
                // F-03: bounded wait; `seek` returns `()`, so a
                // timeout/disconnect is recorded as an `EngineError`
                // event (+ latched status) for `drain_events`. The
                // queued seek still applies on the engine when it runs.
                if let Err(err) = reply_rx.recv_timeout(REPLY_TIMEOUT) {
                    self.note_engine_error(engine_reply_failure("seek", &err));
                }
            }
        }
    }

    /// Set the shuttle rate (device-side sanitized via
    /// [`clamp_rate_preview`]). Rate 0 and reverse (negative) rates
    /// latch the pause gate off; reverse also latches the
    /// `Audio: reverse shuttle silent` status. Applied atomically --
    /// the callback picks it up next block, pitch follows the rate.
    pub fn set_rate(&mut self, rate: f64) {
        let sanitized = clamp_rate_preview(rate);
        self.shared.reverse.store(
            rate.is_finite() && rate < 0.0,
            Ordering::SeqCst,
        );
        self.shared
            .rate_bits
            .store((sanitized as f32).to_bits(), Ordering::SeqCst);
        if sanitized == 0.0 {
            self.shared.playing.store(false, Ordering::SeqCst);
        }
        if let Some(tx) = self.cmd_tx.clone() {
            let _ = tx.send(Cmd::SetRate);
        }
    }

    /// Set the live master/preview gain (sanitized via
    /// [`sanitize_volume`]); the callback multiplies it in, so moves
    /// are glitch-free and need no re-render or thread hop.
    pub fn set_volume(&mut self, linear: f32) {
        self.shared
            .volume_bits
            .store(sanitize_volume(linear).to_bits(), Ordering::SeqCst);
    }

    /// Stop: gate off, flush, position 0 (NOT a transport stop --
    /// rate/volume latching is untouched), best-effort stream pause.
    pub fn stop(&mut self) {
        self.shared.playing.store(false, Ordering::SeqCst);
        if let Some(tx) = self.cmd_tx.clone() {
            let (reply_tx, reply_rx) = mpsc::channel();
            if tx.send(Cmd::Stop { reply: reply_tx }).is_ok() {
                // F-03: bounded wait, recorded like `seek` on failure.
                if let Err(err) = reply_rx.recv_timeout(REPLY_TIMEOUT) {
                    self.note_engine_error(engine_reply_failure("stop", &err));
                }
            }
        }
        self.shared.set_position_frames(0.0);
        self.shared.ended.store(false, Ordering::SeqCst);
    }

    /// Whether the preview engine thread has been spawned
    /// (`cmd_tx.is_some()`): `true` after [`Self::try_new`] eagerly
    /// spawns it, or after a lazy first use spawns it on demand
    /// (e.g. `load_source`/`load_wav`/`load`/`play`) -- `false` on a
    /// fresh [`Self::new`] handle. This means only that the engine
    /// is present; the cpal stream is still built lazily on the
    /// engine thread at first load/play, so this is distinct from
    /// the output device / stream being ready. See
    /// [`Self::backend_label`] (and [`preview_backend_label_for`]),
    /// which composes this same engine-present predicate with the
    /// recorded device name.
    pub fn is_ready(&self) -> bool {
        self.cmd_tx.is_some()
    }

    /// Whether a source is currently loaded (validation passed;
    /// independent of the output device).
    pub fn is_loaded(&self) -> bool {
        self.shared.loaded.load(Ordering::SeqCst)
    }

    /// Whether audio is audibly advancing right now (gate on, not
    /// ended, source loaded, sanitized rate > 0).
    pub fn is_playing(&self) -> bool {
        self.shared.loaded.load(Ordering::SeqCst)
            && self.shared.playing.load(Ordering::SeqCst)
            && !self.shared.ended.load(Ordering::SeqCst)
            && self.shared.rate() > 0.0
    }

    /// Current position in seconds (0 with no source), clamped into
    /// the loaded duration.
    pub fn position_sec(&self) -> f64 {
        if !self.is_loaded() {
            return 0.0;
        }
        let rate = self.shared.wav_rate.load(Ordering::SeqCst);
        if rate == 0 {
            return 0.0;
        }
        let pos = self.shared.position_frames() / rate as f64;
        clamp_position_sec(pos, self.duration_sec())
    }

    /// Loaded duration in seconds (0 with no source).
    pub fn duration_sec(&self) -> f64 {
        if !self.is_loaded() {
            0.0
        } else {
            self.shared.duration_sec()
        }
    }

    /// Name of the output device the stream was built on, if known.
    pub fn device_name(&self) -> Option<String> {
        lock_mutex(&self.shared.device_name).clone()
    }

    /// Coalesced ring-underrun blocks since the current load (the
    /// callback increments once per starved block; surfaced for
    /// diagnostics/status, never as per-block events).
    pub fn underrun_count(&self) -> u64 {
        self.shared.underruns.load(Ordering::SeqCst)
    }

    /// Consume the preview output meter tap (T2841/A1): returns
    /// `(peak_l, peak_r, rms_l, rms_r)` measured over the programme
    /// samples the callback rendered since the last take, **after**
    /// the master gain — the post-fader output as heard. Each call
    /// clears the RMS window; the peak is a hold that decays by
    /// added-audio time (tau
    /// [`PREVIEW_METER_PEAK_DECAY_TAU_SEC`]), so repeated takes with
    /// no new blocks return the held peak unchanged with `0.0` RMS
    /// (paused decay is the caller's tick job; see
    /// [`PeakRmsMeter`]). Peaks/RMS may exceed `1.0` at high master
    /// gain; clamp for display caller-side.
    pub fn take_preview_meter_snapshot(&self) -> (f32, f32, f32, f32) {
        self.shared.take_preview_meter_snapshot()
    }

    /// Frames accumulated in the meter tap since the last
    /// [`Self::take_preview_meter_snapshot`] (peek, no consume):
    /// `0` while paused/gated or when this poll already consumed
    /// the window — lets a poll distinguish "tap published nothing"
    /// from "tap measured silence".
    pub fn preview_meter_frames_since_snapshot(&self) -> u64 {
        self.shared.preview_meter_frames_since_snapshot()
    }

    /// Drain completed loudness sub-blocks (T2854/A2) accumulated by
    /// the callback since the last take: FIFO `(sum_l, sum_r, frames)`
    /// triples, one per 100 ms of rendered post-gain device audio
    /// (see [`LoudnessSubblock`]). Intended poll: every
    /// [`LOUDNESS_POLL_INTERVAL_SEC`] while playing; feed each triple
    /// to the app-owned `LoudnessMeter` (parent adds its
    /// `push_energies` entry — see the loudness-tap section docs).
    /// Empty while paused/gated or before the first 100 ms completes.
    /// If the mailbox overflowed, the oldest triples were dropped
    /// (see [`Self::loudness_dropped_subblocks`]) — the drained energies
    /// have a gap; integrated loudness should be treated accordingly.
    pub fn take_loudness_subblocks(&self) -> Vec<(f64, f64, u32)> {
        self.shared.take_loudness_subblocks()
    }

    /// Loudness sub-blocks dropped since the last seek/load/stop
    /// flush (mailbox overflow past
    /// [`LOUDNESS_MAILBOX_CAPACITY_SUBBLOCKS`], plus any callback
    /// staging overflow). `0` = no loss. Reset by flushes.
    pub fn loudness_dropped_subblocks(&self) -> u64 {
        self.shared.loudness_dropped_subblocks()
    }

    /// Device rate (Hz) the most recently built stream's loudness
    /// accumulator/K coefficients run at; `0` until a stream has been
    /// built. The app should (re)build its `LoudnessMeter` at this
    /// rate when it becomes/changes nonzero. Completed triples carry
    /// their frame counts, so energies remain mean-squares regardless.
    pub fn loudness_sample_rate_hz(&self) -> u32 {
        self.shared.loudness_rate.load(Ordering::SeqCst)
    }

    /// Drain pending events without blocking (egui-frame cadence).
    pub fn drain_events(&mut self) -> Vec<PreviewAudioEvent> {
        let mut events = Vec::new();
        while let Ok(event) = self.events_rx.try_recv() {
            events.push(event);
        }
        events
    }

    /// Honest one-liner for the status row (see [`status_text_for`]).
    pub fn status_text(&self) -> String {
        status_text_for(
            self.position_sec(),
            self.duration_sec(),
            self.is_playing(),
            self.shared.reverse.load(Ordering::SeqCst),
            self.shared.last_error().as_deref(),
        )
    }

    /// One-line preview-backend label (see
    /// [`preview_backend_label_for`]), composed from this handle's
    /// actual free fields: the engine thread has been spawned
    /// (`cmd_tx.is_some()`) and the device the stream was built on
    /// ([`Self::device_name`]).
    pub fn backend_label(&self) -> String {
        preview_backend_label_for(self.cmd_tx.is_some(), self.device_name().as_deref())
    }
}

/// Free-function form of [`AudioPreviewHandle::is_ready`]: whether
/// the preview engine thread has been spawned for `handle`.
/// Delegates directly; see that method for the lazy-stream /
/// not-device-ready distinction and [`AudioPreviewHandle::backend_label`].
pub fn preview_engine_present(handle: &AudioPreviewHandle) -> bool {
    handle.is_ready()
}

impl Drop for AudioPreviewHandle {
    /// Shut the engine down (dropping the stream, joining the
    /// reader, deleting the owned temp) and join the thread. Never
    /// panics; a no-op for a never-started handle. The reply wait is
    /// bounded (audit F-03): on timeout the thread handle is dropped
    /// (detached) instead of joining forever behind a stuck engine,
    /// and its cleanup then completes asynchronously.
    fn drop(&mut self) {
        self.shared.playing.store(false, Ordering::SeqCst);
        if let Some(handle) = self.engine_handle.take() {
            let mut timed_out = false;
            match self.cmd_tx.take() {
                Some(tx) => {
                    let (reply_tx, reply_rx) = mpsc::channel();
                    if tx.send(Cmd::Shutdown { reply: reply_tx }).is_ok() {
                        if let Err(mpsc::RecvTimeoutError::Timeout) =
                            reply_rx.recv_timeout(REPLY_TIMEOUT)
                        {
                            timed_out = true;
                        }
                        // `Disconnected` (engine already gone/exiting):
                        // the join below returns promptly, no detach.
                    }
                }
                // No sender to request shutdown with: never block in
                // `join()` on an engine that cannot be told to exit.
                None => timed_out = true,
            }
            if !timed_out {
                let _ = handle.join();
            }
            // On timeout `handle` drops at scope end, detaching the
            // thread rather than hanging process/handle teardown.
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap(playing: bool, rate: f64, pos: f64) -> TransportSnapshot {
        TransportSnapshot {
            playing,
            rate,
            playhead_sec: pos,
            loop_enabled: false,
        }
    }

    fn output_device(name: &str, is_default: bool) -> AudioDeviceInfo {
        AudioDeviceInfo {
            name: name.to_string(),
            is_default,
        }
    }

    fn collect_until<F>(
        handle: &mut AudioPreviewHandle,
        timeout_ms: u64,
        mut pred: F,
    ) -> Vec<PreviewAudioEvent>
    where
        F: FnMut(&PreviewAudioEvent) -> bool,
    {
        let start = std::time::Instant::now();
        let mut all: Vec<PreviewAudioEvent> = Vec::new();
        loop {
            all.extend(handle.drain_events());
            if all.iter().any(|event| pred(event)) {
                break;
            }
            if start.elapsed() > Duration::from_millis(timeout_ms) {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        all
    }

    // --- Pure helpers -------------------------------------------------------

    #[test]
    fn rate_sanitize_table() {
        assert_eq!(clamp_rate_preview(0.0), 0.0, "rate 0 = paused special");
        assert_eq!(clamp_rate_preview(-0.0), 0.0);
        assert_eq!(clamp_rate_preview(-1.0), 0.0, "reverse gates off");
        assert_eq!(clamp_rate_preview(-4.0), 0.0);
        assert_eq!(clamp_rate_preview(-8.0), 0.0);
        assert_eq!(clamp_rate_preview(f64::NAN), 0.0);
        assert_eq!(clamp_rate_preview(f64::INFINITY), 0.0);
        assert_eq!(clamp_rate_preview(f64::NEG_INFINITY), 0.0);
        assert_eq!(clamp_rate_preview(0.5), 0.5);
        assert_eq!(clamp_rate_preview(1.0), 1.0);
        assert_eq!(clamp_rate_preview(2.5), 2.5);
        assert_eq!(clamp_rate_preview(4.0), 4.0);
        assert_eq!(clamp_rate_preview(8.0), 4.0);
        assert_eq!(clamp_rate_preview(100.0), 4.0);
        // Design-sketch alias agrees.
        for rate in [0.0, -2.0, f64::NAN, 0.25, 1.0, 4.0, 9.0] {
            assert_eq!(sanitize_rate(rate), clamp_rate_preview(rate), "{rate}");
        }
    }

    #[test]
    fn volume_sanitize_table() {
        assert_eq!(sanitize_volume(0.0), 0.0);
        assert_eq!(sanitize_volume(0.5), 0.5);
        assert_eq!(sanitize_volume(1.0), 1.0);
        assert_eq!(sanitize_volume(4.0), 4.0);
        assert_eq!(sanitize_volume(5.0), 4.0);
        assert_eq!(sanitize_volume(f32::MAX), 4.0);
        assert_eq!(sanitize_volume(-1.0), 0.0);
        assert_eq!(sanitize_volume(f32::NEG_INFINITY), 0.0);
        assert_eq!(sanitize_volume(f32::NAN), 0.0, "NaN must never reach samples");
        assert_eq!(sanitize_volume(f32::INFINITY), 4.0, "design 4.7 table");
    }

    #[test]
    fn volume_db_label_table() {
        assert_eq!(volume_db_label(0.0), "0.0 dB");
        assert_eq!(volume_db_label(-0.0), "0.0 dB", "-0.0 normalized to 0.0");
        assert_eq!(volume_db_label(-0.04), "0.0 dB", "renders-'-0.0' normalized");
        assert_eq!(volume_db_label(0.04), "0.0 dB");
        assert_eq!(volume_db_label(1.0), "1.0 dB");
        assert_eq!(volume_db_label(-6.0), "-6.0 dB");
        assert_eq!(volume_db_label(2.56), "2.6 dB");
        assert_eq!(volume_db_label(-12.34), "-12.3 dB");
        assert_eq!(volume_db_label(6.0206), "6.0 dB");
        assert_eq!(volume_db_label(-60.0), "-60.0 dB");
        assert_eq!(volume_db_label(100.0), "100.0 dB", "finite: unclamped");
        assert_eq!(volume_db_label(f32::NAN), "0.0 dB", "NaN -> numeric 0.0");
        // Silence decision pin: -inf is preserved (see volume_db_label docs),
        // never sanitized to the unity label.
        assert_eq!(volume_db_label(f32::NEG_INFINITY), "-inf dB", "silence label");
        assert_eq!(volume_db_label(f32::INFINITY), "inf dB");
    }

    #[test]
    fn volume_linear_label_table() {
        assert_eq!(volume_linear_label(1.0), "0.0 dB", "unity");
        assert_eq!(volume_linear_label(0.5), "-6.0 dB");
        assert_eq!(volume_linear_label(2.0), "6.0 dB");
        assert_eq!(volume_linear_label(0.25), "-12.0 dB");
        assert_eq!(volume_linear_label(0.1), "-20.0 dB");
        assert_eq!(volume_linear_label(0.01), "-40.0 dB");
        assert_eq!(volume_linear_label(0.001), "-60.0 dB");
        assert_eq!(volume_linear_label(4.0), "12.0 dB", "sanitized maximum");
        // sanitize_volume runs first: out-of-range gains clamp to 4.0...
        assert_eq!(volume_linear_label(5.0), "12.0 dB");
        assert_eq!(volume_linear_label(f32::INFINITY), "12.0 dB");
        assert_eq!(volume_linear_label(f32::MAX), "12.0 dB");
        // ...and silence (incl. the fail-silent NaN/negative sanitizations)
        // pins to "-inf dB", never the unity label.
        assert_eq!(volume_linear_label(0.0), "-inf dB", "silence label");
        assert_eq!(volume_linear_label(-0.0), "-inf dB");
        assert_eq!(volume_linear_label(-1.0), "-inf dB");
        assert_eq!(volume_linear_label(f32::NEG_INFINITY), "-inf dB");
        assert_eq!(
            volume_linear_label(f32::NAN),
            "-inf dB",
            "NaN gain fails silent via sanitize_volume"
        );
        // Consistency: the label is the dB conversion (20*log10) formatted
        // by volume_db_label for every in-range gain.
        for linear in [0.001_f32, 0.1, 0.25, 0.5, 1.0, 2.0, 4.0] {
            assert_eq!(
                volume_linear_label(linear),
                volume_db_label(20.0 * linear.log10()),
                "{linear}"
            );
        }
        assert_eq!(
            volume_linear_label(0.0),
            volume_db_label(f32::NEG_INFINITY),
            "silence agrees across both labels"
        );
    }

    #[test]
    fn ring_capacity_is_two_seconds() {
        assert_eq!(ring_capacity_frames(48_000), 96_000);
        assert_eq!(ring_capacity_frames(48_000), RING_CAPACITY_FRAMES);
        assert_eq!(ring_capacity_frames(44_100), 88_200);
        assert_eq!(ring_capacity_frames(22_050), 44_100);
        assert_eq!(ring_capacity_frames(8_000), 16_000);
        assert_eq!(ring_capacity_frames(0), RING_CAPACITY_FRAMES, "0 sanitizes");
        assert_eq!(ring_capacity_frames(1), 2);
    }

    #[test]
    fn seek_target_frame_clamps() {
        assert_eq!(seek_target_frame(1.0, 48_000, 100_000), 48_000);
        assert_eq!(seek_target_frame(1.5, 48_000, 100_000), 72_000);
        assert_eq!(seek_target_frame(0.0, 48_000, 100_000), 0);
        assert_eq!(seek_target_frame(-3.0, 48_000, 100_000), 0);
        assert_eq!(seek_target_frame(f64::NAN, 48_000, 100_000), 0);
        assert_eq!(seek_target_frame(f64::NEG_INFINITY, 48_000, 100_000), 0);
        assert_eq!(seek_target_frame(100.0, 48_000, 100_000), 100_000, "past end clamps");
        assert_eq!(seek_target_frame(f64::INFINITY, 48_000, 100_000), 100_000);
        assert_eq!(seek_target_frame(1.0, 0, 100_000), 0, "zero rate");
        assert_eq!(seek_target_frame(1.0, 48_000, 0), 0, "zero total");
        assert_eq!(seek_target_frame(0.5, 44_100, 100_000), 22_050);
    }

    #[test]
    fn output_step_table() {
        assert_eq!(output_step(1.0, 48_000, 48_000), 1.0);
        assert_eq!(output_step(2.0, 48_000, 48_000), 2.0);
        assert_eq!(output_step(0.5, 48_000, 48_000), 0.5);
        assert_eq!(output_step(4.0, 48_000, 48_000), 4.0);
        assert_eq!(output_step(8.0, 48_000, 48_000), 4.0, "clamped rate");
        let converted = output_step(1.0, 48_000, 44_100);
        assert!((converted - 48_000.0 / 44_100.0).abs() < 1e-12, "{converted}");
        let down = output_step(1.0, 44_100, 48_000);
        assert!((down - 44_100.0 / 48_000.0).abs() < 1e-12, "{down}");
        assert_eq!(output_step(0.0, 48_000, 48_000), 0.0, "gated");
        assert_eq!(output_step(-2.0, 48_000, 48_000), 0.0, "reverse gated");
        assert_eq!(output_step(f64::NAN, 48_000, 48_000), 0.0);
        assert_eq!(output_step(1.0, 0, 48_000), 0.0);
        assert_eq!(output_step(1.0, 48_000, 0), 0.0);
    }

    #[test]
    fn advance_position_table() {
        assert_eq!(advance_position(0.0, 48_000, 1.0, 10.0), 1.0);
        assert_eq!(advance_position(0.0, 48_000, 2.0, 10.0), 2.0);
        assert_eq!(advance_position(0.0, 24_000, 0.5, 10.0), 0.25);
        assert_eq!(advance_position(1.5, 24_000, 1.0, 10.0), 2.0);
        assert_eq!(advance_position(1.5, 0, 1.0, 10.0), 1.5);
        assert_eq!(advance_position(1.5, 48_000, 0.0, 10.0), 1.5, "rate 0 gate");
        assert_eq!(advance_position(1.5, 48_000, -2.0, 10.0), 1.5, "reverse gate");
        assert_eq!(advance_position(1.5, 48_000, f64::NAN, 10.0), 1.5);
        assert_eq!(advance_position(9.0, 48_000, 2.0, 10.0), 10.0, "clamps at end");
        assert_eq!(advance_position(12.0, 0, 1.0, 10.0), 10.0, "pos clamps");
        assert_eq!(advance_position(-5.0, 48_000, 1.0, 10.0), 1.0, "neg pos -> 0");
        assert_eq!(advance_position(f64::NAN, 48_000, 1.0, 10.0), 1.0);
        assert_eq!(advance_position(1.0, 48_000, 1.0, 0.0), 2.0, "unknown duration");
        assert_eq!(advance_position(0.0, 96_000, 8.0, 100.0), 8.0, "rate clamped 4x");
    }

    #[test]
    fn interpolate_at_chunk_table() {
        let chunk = [0.0f32, 10.0, 1.0, 11.0, 2.0, 12.0];
        assert_eq!(interpolate_at(&chunk, 0.0), (0.0, 10.0));
        assert_eq!(interpolate_at(&chunk, 1.0), (1.0, 11.0));
        assert_eq!(interpolate_at(&chunk, 2.0), (2.0, 12.0));
        assert_eq!(interpolate_at(&chunk, 0.5), (0.5, 10.5));
        assert_eq!(interpolate_at(&chunk, 1.25), (1.25, 11.25));
        assert_eq!(interpolate_at(&chunk, 99.0), (2.0, 12.0), "clamps to last");
        assert_eq!(interpolate_at(&chunk, -3.0), (0.0, 10.0), "clamps to first");
        assert_eq!(interpolate_at(&chunk, f64::NAN), (0.0, 0.0), "non-finite silence");
        assert_eq!(interpolate_at(&[], 0.0), (0.0, 0.0));
        assert_eq!(interpolate_at(&[7.0], 0.0), (0.0, 0.0), "no complete frame");
        // Trailing odd sample ignored.
        assert_eq!(interpolate_at(&[1.0, 2.0, 99.0], 0.0), (1.0, 2.0));
    }

    #[test]
    fn stereo_to_channel_mapping() {
        assert_eq!(map_stereo_to_channel((1.0, 0.5), 1, 0), 0.75, "mono downmix");
        assert_eq!(map_stereo_to_channel((1.0, 0.5), 2, 0), 1.0);
        assert_eq!(map_stereo_to_channel((1.0, 0.5), 2, 1), 0.5);
        assert_eq!(map_stereo_to_channel((1.0, 0.5), 6, 2), 1.0, "extras duplicate L");
        assert_eq!(map_stereo_to_channel((1.0, 0.5), 0, 0), 0.0);
    }

    // --- Fade gains (T1802) -------------------------------------------------
    // All table values are exactly representable binary fractions, so
    // the assertions are exact `assert_eq!`, not approximations.

    #[test]
    fn fade_gain_at_ramps_midpoints_and_edges() {
        // Fade-in [1, 3), plateau [3, 5], fade-out [5, 7).
        let gain = |t: f64| fade_gain_at(t, 1.0, 2.0, 5.0, 2.0);
        assert_eq!(gain(0.0), 0.0, "before fade-in");
        assert_eq!(gain(1.0), 0.0, "fade-in start edge");
        assert_eq!(gain(2.0), 0.5, "fade-in midpoint");
        assert_eq!(gain(2.5), 0.75, "fade-in three-quarters");
        assert_eq!(gain(3.0), 1.0, "fade-in end edge");
        assert_eq!(gain(4.0), 1.0, "between windows");
        assert_eq!(gain(5.0), 1.0, "fade-out start edge");
        assert_eq!(gain(6.0), 0.5, "fade-out midpoint");
        assert_eq!(gain(6.5), 0.25, "fade-out three-quarters down");
        assert_eq!(gain(7.0), 0.0, "fade-out end edge");
        assert_eq!(gain(8.0), 0.0, "after fade-out");
    }

    #[test]
    fn fade_gain_at_overlapping_windows_multiply() {
        // Fade-in [0, 4), fade-out [2, 6): the gain is the product.
        let gain = |t: f64| fade_gain_at(t, 0.0, 4.0, 2.0, 4.0);
        assert_eq!(gain(1.0), 0.25, "0.25 * 1");
        assert_eq!(gain(2.0), 0.5, "0.5 * 1 (fade-out start edge)");
        assert_eq!(gain(3.0), 0.5625, "0.75 * 0.75, multiplied not maxed");
        assert_eq!(gain(4.0), 0.5, "1 * 0.5 (fade-in end edge)");
        assert_eq!(gain(5.0), 0.25, "1 * 0.25");
        assert_eq!(gain(6.0), 0.0, "1 * 0 (fade-out end edge)");
    }

    #[test]
    fn fade_gain_at_instant_step_for_nonpositive_durations() {
        let absent = f64::NAN;
        // Zero-duration fade-in steps 0 -> 1 at its start (inclusive).
        let step_in = |t: f64| fade_gain_at(t, 2.0, 0.0, absent, absent);
        assert_eq!(step_in(1.0), 0.0, "before the step");
        assert_eq!(step_in(2.0), 1.0, "at the step");
        assert_eq!(step_in(3.0), 1.0, "after the step");
        // Zero-duration fade-out steps 1 -> 0 at its start (inclusive).
        let step_out = |t: f64| fade_gain_at(t, absent, absent, 6.0, 0.0);
        assert_eq!(step_out(5.0), 1.0, "before the step");
        assert_eq!(step_out(6.0), 0.0, "at the step");
        assert_eq!(step_out(7.0), 0.0, "after the step");
        // Negative durations are the same instant step at the start;
        // the nominal end (start + dur) is ignored.
        assert_eq!(fade_gain_at(1.0, 2.0, -2.0, absent, absent), 0.0);
        assert_eq!(fade_gain_at(2.0, 2.0, -2.0, absent, absent), 1.0);
        assert_eq!(fade_gain_at(5.0, absent, absent, 6.0, -1.0), 1.0);
        assert_eq!(fade_gain_at(6.0, absent, absent, 6.0, -1.0), 0.0);
    }

    #[test]
    fn fade_gain_at_nonfinite_windows_are_ignored() {
        let absent = (f64::NAN, f64::NAN);
        // Every non-finite start/duration pairing disables that window
        // (factor 1) -- notably a non-finite duration is NOT a step.
        let invalid = [
            (f64::NAN, 2.0),
            (1.0, f64::NAN),
            (1.0, f64::INFINITY),
            (1.0, f64::NEG_INFINITY),
            (f64::INFINITY, 2.0),
            (f64::NEG_INFINITY, 2.0),
        ];
        for (start, dur) in invalid {
            for t in [0.0, 1.0, 2.0, 50.0] {
                assert_eq!(
                    fade_gain_at(t, start, dur, absent.0, absent.1),
                    1.0,
                    "ignored fade-in ({start}, {dur}) at {t}"
                );
                assert_eq!(
                    fade_gain_at(t, absent.0, absent.1, start, dur),
                    1.0,
                    "ignored fade-out ({start}, {dur}) at {t}"
                );
            }
        }
        // Ignoring one window leaves the other fully in force.
        assert_eq!(fade_gain_at(2.0, f64::NAN, 2.0, 5.0, 2.0), 1.0);
        assert_eq!(fade_gain_at(6.0, f64::NAN, 2.0, 5.0, 2.0), 0.5);
        assert_eq!(fade_gain_at(2.0, 1.0, 2.0, f64::NAN, 2.0), 0.5);
        assert_eq!(fade_gain_at(6.0, 1.0, 2.0, f64::NAN, 2.0), 1.0);
    }

    #[test]
    fn fade_gain_at_nonfinite_time() {
        let absent = f64::NAN;
        // NaN time: silenced when a valid window exists, unaffected
        // (unity) when no window is valid.
        assert_eq!(fade_gain_at(f64::NAN, 1.0, 2.0, 5.0, 2.0), 0.0);
        assert_eq!(fade_gain_at(f64::NAN, 1.0, 2.0, absent, absent), 0.0);
        assert_eq!(fade_gain_at(f64::NAN, absent, absent, absent, absent), 1.0);
        // Infinities follow the ordinary comparisons.
        assert_eq!(
            fade_gain_at(f64::INFINITY, 1.0, 2.0, 5.0, 2.0),
            0.0,
            "after fade-out"
        );
        assert_eq!(
            fade_gain_at(f64::INFINITY, 1.0, 2.0, absent, absent),
            1.0,
            "after fade-in"
        );
        assert_eq!(
            fade_gain_at(f64::NEG_INFINITY, 1.0, 2.0, 5.0, 2.0),
            0.0,
            "before fade-in"
        );
        assert_eq!(
            fade_gain_at(f64::NEG_INFINITY, absent, absent, 5.0, 2.0),
            1.0,
            "before fade-out"
        );
    }

    #[test]
    fn fade_gains_for_block_table() {
        let absent = f64::NAN;
        // Rate 0 -> unity block, whatever the windows/start say.
        assert_eq!(
            fade_gains_for_block(0.0, 0, 4, 0.0, 2.0, 5.0, 2.0),
            vec![1.0, 1.0, 1.0, 1.0],
            "zero rate"
        );
        assert_eq!(
            fade_gains_for_block(f64::NAN, 0, 2, 0.0, 2.0, 5.0, 2.0),
            vec![1.0, 1.0],
            "zero rate wins over NaN start"
        );
        // Empty block is empty at any rate.
        assert_eq!(
            fade_gains_for_block(0.0, 48_000, 0, 0.0, 2.0, 5.0, 2.0),
            Vec::<f32>::new()
        );
        assert_eq!(
            fade_gains_for_block(0.0, 0, 0, 0.0, 2.0, 5.0, 2.0),
            Vec::<f32>::new()
        );
        // 2 Hz block (0.5 s steps) starting at the fade-in start edge.
        assert_eq!(
            fade_gains_for_block(1.0, 2, 5, 1.0, 2.0, absent, absent),
            vec![0.0, 0.25, 0.5, 0.75, 1.0],
            "fade-in ramp"
        );
        // Same spacing across the fade-out.
        assert_eq!(
            fade_gains_for_block(5.0, 2, 5, absent, absent, 5.0, 2.0),
            vec![1.0, 0.75, 0.5, 0.25, 0.0],
            "fade-out ramp"
        );
        // NaN start propagates per-sample (documented time_sec rule).
        assert_eq!(
            fade_gains_for_block(f64::NAN, 48_000, 2, 1.0, 2.0, absent, absent),
            vec![0.0, 0.0],
            "NaN start with a valid window"
        );
        assert_eq!(
            fade_gains_for_block(f64::NAN, 48_000, 2, absent, absent, absent, absent),
            vec![1.0, 1.0],
            "NaN start with no valid window"
        );
    }

    #[test]
    fn status_text_table() {
        assert_eq!(
            status_text_for(1.24, 3.44, false, false, None),
            "Audio: 1.2s / 3.4s"
        );
        assert_eq!(
            status_text_for(0.0, 10.0, true, false, None),
            "Audio: 0.0s / 10.0s"
        );
        assert_eq!(
            status_text_for(99.0, 10.0, false, false, None),
            "Audio: 10.0s / 10.0s",
            "position clamps"
        );
        assert_eq!(
            status_text_for(0.0, 0.0, false, false, None),
            "Audio: no source loaded"
        );
        assert_eq!(
            status_text_for(1.0, 0.0, false, false, None),
            "Audio: no source loaded"
        );
        assert_eq!(
            status_text_for(1.0, 10.0, true, true, None),
            "Audio: reverse shuttle silent"
        );
        assert_eq!(
            status_text_for(1.0, 10.0, false, false, Some("no output device")),
            "Audio unavailable: no output device"
        );
        assert_eq!(
            status_text_for(1.0, 10.0, false, true, Some("no output device")),
            "Audio unavailable: no output device",
            "latched error wins over reverse"
        );
        assert_eq!(
            status_text_for(1.24, 3.44, false, false, Some("  ")),
            "Audio: 1.2s / 3.4s",
            "blank error ignored"
        );
        // Design-sketch alias agrees.
        assert_eq!(
            pump_status_text_for(1.24, 3.44, false, false, None),
            status_text_for(1.24, 3.44, false, false, None)
        );
    }

    #[test]
    fn preview_backend_label_for_table() {
        // No backend: not initialized, device name ignored.
        assert_eq!(
            preview_backend_label_for(false, None),
            "Audio preview: not initialized"
        );
        assert_eq!(
            preview_backend_label_for(false, Some("Speakers")),
            "Audio preview: not initialized",
            "no backend: device name ignored"
        );
        // Backend present, no usable device name recorded yet.
        assert_eq!(preview_backend_label_for(true, None), "Audio preview: ready");
        assert_eq!(
            preview_backend_label_for(true, Some("   ")),
            "Audio preview: ready",
            "blank device name is no device name"
        );
        assert_eq!(
            preview_backend_label_for(true, Some("")),
            "Audio preview: ready",
            "empty device name is no device name"
        );
        // Backend present with a device: ready, name shown trimmed.
        assert_eq!(
            preview_backend_label_for(true, Some("Speakers")),
            "Audio preview: ready (Speakers)"
        );
        assert_eq!(
            preview_backend_label_for(true, Some("  Speakers  ")),
            "Audio preview: ready (Speakers)",
            "device name is trimmed"
        );
    }

    #[test]
    fn backend_label_handle_not_initialized() {
        // A fresh handle has spawned no engine thread (lazy `new()`),
        // so the composed label is the not-initialized variant.
        let handle = AudioPreviewHandle::new();
        assert_eq!(handle.backend_label(), "Audio preview: not initialized");
    }

    #[test]
    fn is_ready_fresh_handle_false() {
        // A fresh handle has spawned no engine thread (lazy `new()`),
        // so neither the method nor the free-function form is ready.
        let handle = AudioPreviewHandle::new();
        assert!(!handle.is_ready());
        assert!(!preview_engine_present(&handle));
    }

    // --- Audio output device selection (MIGRATION 3.9.5, T1711) -------------

    #[test]
    fn resolve_output_device_name_table() {
        let empty: Vec<AudioDeviceInfo> = Vec::new();
        assert_eq!(resolve_output_device_name(None, &empty), None);
        assert_eq!(resolve_output_device_name(Some(""), &empty), None);
        assert_eq!(resolve_output_device_name(Some("   "), &empty), None);
        assert_eq!(resolve_output_device_name(Some("Speakers"), &empty), None);

        let with_default = vec![
            output_device("Headphones", false),
            output_device("Speakers", true),
            output_device("USB Mic", false),
        ];
        // None/blank -> the marked default.
        for requested in [None, Some(""), Some("   ")] {
            assert_eq!(
                resolve_output_device_name(requested, &with_default),
                Some("Speakers".to_string()),
                "{requested:?}"
            );
        }
        // Exact (case-sensitive) matches; the request is trimmed first.
        assert_eq!(
            resolve_output_device_name(Some("Headphones"), &with_default),
            Some("Headphones".to_string())
        );
        assert_eq!(
            resolve_output_device_name(Some("  USB Mic  "), &with_default),
            Some("USB Mic".to_string())
        );
        // Unknown / differently-cased names -> None (the caller falls
        // back to the system-default device explicitly; resolve itself
        // never substitutes a different named device).
        assert_eq!(resolve_output_device_name(Some("Missing"), &with_default), None);
        assert_eq!(resolve_output_device_name(Some("speakers"), &with_default), None);

        // No marked default -> first usable device.
        let no_default = vec![
            output_device("Headphones", false),
            output_device("Speakers", false),
        ];
        assert_eq!(
            resolve_output_device_name(None, &no_default),
            Some("Headphones".to_string())
        );
        assert_eq!(
            resolve_output_device_name(Some("  "), &no_default),
            Some("Headphones".to_string())
        );
        assert_eq!(
            resolve_output_device_name(Some("Speakers"), &no_default),
            Some("Speakers".to_string())
        );

        // Multiple marked defaults (fake list) -> the first marked one.
        let multi_default = vec![
            output_device("A", false),
            output_device("B", true),
            output_device("C", true),
        ];
        assert_eq!(
            resolve_output_device_name(None, &multi_default),
            Some("B".to_string())
        );

        // Enumeration output is already trimmed; padded/blank fake
        // names are canonicalised/skipped by the pure helper.
        let padded = vec![output_device("  ", true), output_device("  Speakers  ", false)];
        assert_eq!(
            resolve_output_device_name(None, &padded),
            Some("Speakers".to_string())
        );
        assert_eq!(
            resolve_output_device_name(Some("Speakers"), &padded),
            Some("Speakers".to_string())
        );
        assert_eq!(
            resolve_output_device_name(Some("  Speakers  "), &padded),
            Some("Speakers".to_string())
        );
    }

    #[test]
    fn output_device_summary_table() {
        assert_eq!(output_device_summary(&[]), "No output devices");
        assert_eq!(
            output_device_summary(&[output_device("  ", false)]),
            "No output devices",
            "no usable name is no device"
        );
        assert_eq!(
            output_device_summary(&[
                output_device("Speakers", true),
                output_device("Headphones", false),
            ]),
            "System default: Speakers"
        );
        assert_eq!(
            output_device_summary(&[
                output_device("Headphones", false),
                output_device("Speakers", true),
            ]),
            "System default: Speakers",
            "marked default wins wherever it sits"
        );
        // No marked default: the resolve fallback (first usable device)
        // is what the summary reports.
        assert_eq!(
            output_device_summary(&[
                output_device("Headphones", false),
                output_device("Speakers", false),
            ]),
            "System default: Headphones"
        );
    }

    #[test]
    #[ignore = "needs audio device: manual only (cpal output enumeration crashes device-less CI runners; CI device-less runner cpal crash 2026-12-14 (exit 139 @25003ee); see TEST-CRASH-HUNT); manual run: cargo test -p openreel-native-editor -- --ignored enumerate_output_devices_shape_only"]
    fn enumerate_output_devices_shape_only() {
        // Host-dependent shape test: CI runners may have no audio host
        // or devices, in which case an empty vec is the correct shape.
        // No device population is asserted -- only invariants every
        // host must satisfy (and that enumeration never panics).
        let devices = enumerate_output_devices();
        assert!(
            devices.iter().filter(|device| device.is_default).count() <= 1,
            "at most one default: {devices:?}"
        );
        for device in &devices {
            assert!(!device.name.is_empty(), "name non-empty: {device:?}");
            assert_eq!(device.name, device.name.trim(), "name trimmed: {device:?}");
        }
        if devices.is_empty() {
            assert_eq!(output_device_summary(&devices), "No output devices");
        } else {
            assert!(output_device_summary(&devices).starts_with("System default: "));
        }
    }

    // --- Audio output device object lookup by name (T1861) ------------------

    #[test]
    fn find_output_device_by_name_blank_name_err() {
        // Blank names are rejected before any host is touched.
        for name in ["", "   ", "\t\n"] {
            match find_output_device_by_name(name) {
                Err(err) => assert_eq!(err, "device name must not be empty", "{name:?}"),
                Ok(_) => panic!("blank device name must be Err: {name:?}"),
            }
        }
    }

    #[test]
    #[ignore = "needs audio device: manual only (cpal output enumeration crashes device-less CI runners; CI device-less runner cpal crash 2026-12-14 (exit 139 @25003ee); see TEST-CRASH-HUNT); manual run: cargo test -p openreel-native-editor -- --ignored find_output_device_by_name_unknown_name_err_contains_name"]
    fn find_output_device_by_name_unknown_name_err_contains_name() {
        // Host may have devices on CI, but this name is guaranteed to miss.
        let unknown = "OpenReel T1861 device definitely not present 9f3k2";
        match find_output_device_by_name(unknown) {
            Err(err) => assert!(err.contains(unknown), "err must contain name: {err}"),
            Ok(_) => panic!("unknown device name must be Err"),
        }
    }

    #[test]
    #[ignore = "needs audio device: manual only (cpal output enumeration crashes device-less CI runners; see TEST-CRASH-HUNT); CI device-less runner cpal crash 2026-12-14 (exit 139 @25003ee); manual run: cargo test -p openreel-native-editor -- --ignored default_output_device_or_err_shape_only"]
    fn default_output_device_or_err_shape_only() {
        // Host-dependent shape test: a default device may or may not
        // exist on the CI host; either outcome is correct, and neither
        // may panic.
        match default_output_device_or_err() {
            Ok(_device) => {}
            Err(_err) => {}
        }
    }

    // --- Named-device preview routing (T2009) --------------------------------

    #[test]
    fn resolve_preview_device_none_and_blank_mean_default() {
        // None/blank -> Ok(None): no host is touched and the caller
        // keeps the existing default-device probe unchanged.
        for name in [None, Some(""), Some("   "), Some("\t\n")] {
            match resolve_preview_device(name) {
                Ok(None) => {}
                Ok(Some(_)) => panic!("{name:?} must resolve to the default path (None)"),
                Err(err) => panic!("{name:?} must not be an error, got {err}"),
            }
        }
    }

    #[test]
    #[ignore = "needs audio device: manual only (cpal output enumeration crashes device-less CI runners; CI device-less runner cpal crash 2026-12-14 (exit 139 @25003ee); see TEST-CRASH-HUNT); manual run: cargo test -p openreel-native-editor -- --ignored resolve_preview_device_unknown_name_err_contains_name"]
    fn resolve_preview_device_unknown_name_err_contains_name() {
        // Host may have devices on CI, but this name is guaranteed to miss.
        let unknown = "OpenReel T2009 device definitely not present 9f3k2";
        match resolve_preview_device(Some(unknown)) {
            Err(err) => assert!(err.contains(unknown), "err must contain name: {err}"),
            Ok(_) => panic!("unknown device name must be Err"),
        }
        // The request is trimmed before lookup, so a padded unknown
        // name is reported trimmed.
        match resolve_preview_device(Some("  OpenReel T2009 missing 9f3k2  ")) {
            Err(err) => {
                assert!(err.contains("OpenReel T2009 missing 9f3k2"), "{err}");
            }
            Ok(_) => panic!("unknown padded device name must be Err"),
        }
    }

    #[test]
    #[ignore = "needs audio device: manual only (cpal output enumeration crashes device-less CI runners; CI device-less runner cpal crash 2026-12-14 (exit 139 @25003ee); see TEST-CRASH-HUNT); manual run: cargo test -p openreel-native-editor -- --ignored handle_load_wav_unknown_device_emits_stream_error_after_loaded"]
    fn handle_load_wav_unknown_device_emits_stream_error_after_loaded() {
        // A valid WAV on an unknown named device: validation/reader
        // succeed (`Loaded`, source stays loaded), then the engine's
        // stream build fails through the existing `StreamError`
        // reporting path -- deterministic with or without a host.
        let path = std::env::temp_dir().join(format!(
            "openreel-preview-audio-t2009-unknown-{}.wav",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        {
            let spec = hound::WavSpec {
                channels: 2,
                sample_rate: 48_000,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            };
            let mut writer = hound::WavWriter::create(&path, spec).expect("write t2009 wav");
            for _ in 0..480u32 {
                writer.write_sample(0i16).expect("left sample");
                writer.write_sample(0i16).expect("right sample");
            }
            writer.finalize().expect("finalize t2009 wav");
        }

        let unknown = "OpenReel T2009 device definitely not present 9f3k2";
        let mut handle = AudioPreviewHandle::new();
        handle.load_wav_with_device(&path, Some(unknown));
        let events = collect_until(&mut handle, 3_000, |event| {
            matches!(event, PreviewAudioEvent::StreamError(_))
        });
        assert!(
            events
                .iter()
                .any(|event| matches!(event, PreviewAudioEvent::Loaded { .. })),
            "Loaded expected before the device failure: {events:?}"
        );
        let message = events.iter().find_map(|event| match event {
            PreviewAudioEvent::StreamError(message) => Some(message.clone()),
            _ => None,
        });
        let message = message.expect("StreamError event drained");
        assert!(message.contains(unknown), "{message}");
        assert!(handle.is_loaded(), "source stays loaded on device failure");
        drop(handle);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn transport_command_table() {
        // paused -> playing: PlayAt at the playhead.
        assert_eq!(
            transport_command_for(&snap(false, 1.0, 2.0), &snap(true, 1.0, 2.0), 10.0),
            AudioCommand::PlayAt(2.0)
        );
        assert_eq!(
            transport_command_for(&snap(false, 1.0, 99.0), &snap(true, 1.0, 99.0), 10.0),
            AudioCommand::PlayAt(10.0),
            "PlayAt clamps to duration"
        );
        // playing -> paused: Pause.
        assert_eq!(
            transport_command_for(&snap(true, 1.0, 2.0), &snap(false, 1.0, 2.016), 10.0),
            AudioCommand::Pause
        );
        // rate -> 0 while "playing" is a pause (rate 0 special case).
        assert_eq!(
            transport_command_for(&snap(true, 1.0, 2.0), &snap(true, 0.0, 2.0), 10.0),
            AudioCommand::Pause
        );
        // reverse shuttle: Pause (labelled silence downstream).
        assert_eq!(
            transport_command_for(&snap(true, 1.0, 2.0), &snap(true, -2.0, 2.0), 10.0),
            AudioCommand::Pause
        );
        // seek while playing: Seek preserving the gate.
        assert_eq!(
            transport_command_for(&snap(true, 1.0, 2.0), &snap(true, 1.0, 5.0), 10.0),
            AudioCommand::Seek(5.0)
        );
        // loop wrap: backward jump while playing+looping is the same Seek.
        let mut prev = snap(true, 1.0, 9.9);
        let mut cur = snap(true, 1.0, 0.1);
        prev.loop_enabled = true;
        cur.loop_enabled = true;
        assert_eq!(
            transport_command_for(&prev, &cur, 10.0),
            AudioCommand::Seek(0.1)
        );
        // seek while paused: Seek only.
        assert_eq!(
            transport_command_for(&snap(false, 1.0, 2.0), &snap(false, 1.0, 7.0), 10.0),
            AudioCommand::Seek(7.0)
        );
        // sub-tolerance tick advance: None.
        assert_eq!(
            transport_command_for(&snap(true, 1.0, 2.0), &snap(true, 1.0, 2.016), 10.0),
            AudioCommand::None
        );
        assert_eq!(
            transport_command_for(&snap(false, 1.0, 2.0), &snap(false, 1.0, 2.1), 10.0),
            AudioCommand::None,
            "small paused move ignored"
        );
        // rate change only, no jump: SetRate (sanitized).
        assert_eq!(
            transport_command_for(&snap(true, 1.0, 2.0), &snap(true, 2.0, 2.016), 10.0),
            AudioCommand::SetRate(2.0)
        );
        assert_eq!(
            transport_command_for(&snap(true, 1.0, 2.0), &snap(true, 8.0, 2.016), 10.0),
            AudioCommand::SetRate(4.0),
            "rate sanitized before comparison"
        );
        // No transition at all: None.
        assert_eq!(
            transport_command_for(&snap(false, 1.0, 2.0), &snap(false, 1.0, 2.0), 10.0),
            AudioCommand::None
        );
    }

    #[test]
    fn error_display_and_codes() {
        assert_eq!(
            AudioPreviewError::NoDevice(String::new()).to_string(),
            "no output device"
        );
        assert_eq!(
            AudioPreviewError::NoDevice("no output device".to_string()).code(),
            "no-device"
        );
        assert_eq!(
            AudioPreviewError::Decode("ffmpeg exploded".to_string()).to_string(),
            "ffmpeg exploded"
        );
        assert_eq!(AudioPreviewError::Decode("x".to_string()).code(), "decode");
        assert_eq!(AudioPreviewError::Spawn("x".to_string()).code(), "spawn");
        assert_eq!(
            AudioPreviewError::UnsupportedConfig(String::new()).to_string(),
            "unsupported audio output configuration"
        );
        assert_eq!(
            AudioPreviewError::InvalidSource(String::new()).to_string(),
            "invalid preview audio source"
        );
    }

    #[test]
    fn build_preview_decode_args_golden_argv() {
        let args = build_preview_decode_args(
            Path::new("in put.mov"),
            Path::new("out put.wav"),
        );
        let expected: Vec<OsString> = [
            "-hide_banner",
            "-protocol_whitelist",
            "file",
            "-i",
            "in put.mov",
            "-vn",
            "-ac",
            "2",
            "-ar",
            "48000",
            "-c:a",
            "pcm_s16le",
            "-f",
            "wav",
            "out put.wav",
        ]
        .iter()
        .map(|arg| OsString::from(*arg))
        .collect();
        assert_eq!(args, expected);
        // Whitelist immediately precedes -i; spaced path is one OsString.
        let text: Vec<String> = args.iter().map(|a| a.to_string_lossy().into_owned()).collect();
        assert_eq!(text[1], "-protocol_whitelist");
        assert_eq!(text[2], "file");
        assert_eq!(text[3], "-i");
        assert_eq!(text[4], "in put.mov");
    }

    #[test]
    fn preview_temp_wav_path_unique_under_temp_dir() {
        let a = preview_temp_wav_path();
        let b = preview_temp_wav_path();
        assert_ne!(a, b);
        assert_eq!(a.parent(), Some(std::env::temp_dir().as_path()));
        assert_eq!(a.extension(), Some(std::ffi::OsStr::new("wav")));
        let name = a.file_name().expect("temp path has a name").to_string_lossy();
        assert!(name.starts_with("openreel-preview-audio-"), "{name}");
        assert!(name.ends_with(".wav"), "{name}");
    }

    #[test]
    fn programme_cache_path_contains_hash_hex_and_is_stable() {
        let hash = 0x0123_4567_89ab_cdef_u64;
        let path = programme_cache_path(hash);
        let text = path.to_string_lossy();
        let padded_hex = format!("{hash:016x}");
        let plain_hex = format!("{hash:x}");
        assert!(text.contains(padded_hex.as_str()), "{text}");
        assert!(text.contains(plain_hex.as_str()), "{text}");
        assert!(text.ends_with(".wav"), "{text}");
        assert_eq!(
            path.parent(),
            Some(std::env::temp_dir().join("openreel-preview-audio").as_path())
        );
        assert_eq!(path.extension(), Some(std::ffi::OsStr::new("wav")));
        assert_eq!(
            path.file_name().expect("cache path has a name").to_string_lossy(),
            "0123456789abcdef.wav"
        );
        // Stable for the same hash.
        assert_eq!(programme_cache_path(hash), path);
    }

    #[test]
    fn programme_cache_path_distinct_hashes_distinct_paths() {
        assert_ne!(
            programme_cache_path(0x0123_4567_89ab_cdef),
            programme_cache_path(0x0123_4567_89ab_cdee)
        );
        assert_ne!(programme_cache_path(0), programme_cache_path(u64::MAX));
    }

    #[test]
    fn programme_wav_is_cached_false_for_unseen_hash() {
        // u64::MAX - 1: a leftover cache file for this exact hash in the
        // shared temp dir is negligibly unlikely.
        assert!(!programme_wav_is_cached(u64::MAX - 1));
    }

    #[test]
    fn decode_preview_wav_missing_ffmpeg_is_deterministic() {
        let missing = Path::new("definitely-missing-ffmpeg-t1480");
        let output = preview_temp_wav_path();
        let err = decode_preview_wav(missing, Path::new("input.wav"), &output)
            .expect_err("missing ffmpeg must fail");
        assert_eq!(err, format!("ffmpeg not found: {}", missing.display()));
        assert!(!output.exists(), "no output created on the failure path");
    }

    #[test]
    fn validate_missing_wav_is_honest_error() {
        let missing = Path::new("definitely-missing-preview-audio-t1480.wav");
        let err = PreviewAudioSource::from_wav(missing).expect_err("missing wav");
        assert!(err.contains("definitely-missing-preview-audio-t1480.wav"), "{err}");
        assert!(err.contains("failed to open preview audio"), "{err}");
    }

    // --- RingBuffer ---------------------------------------------------------

    #[test]
    fn ring_push_frame_and_window_edges() {
        let mut ring = RingBuffer::new(3);
        assert_eq!(ring.capacity_frames(), 3);
        assert_eq!(ring.generation(), 0);
        assert_eq!(ring.push(&[1.0, 2.0, 3.0, 4.0], 0), 2);
        assert_eq!(ring.len_frames(), 2);
        assert_eq!(ring.available_frames(), 2);
        assert_eq!(ring.frame_at(0), (1.0, 2.0));
        assert_eq!(ring.frame_at(1), (3.0, 4.0));
        assert_eq!(ring.frame_at(2), (0.0, 0.0), "past len is silence");
        assert_eq!(ring.frame_at(999), (0.0, 0.0));
        // Full ring refuses the overflow (never overwrites).
        assert_eq!(ring.push(&[5.0, 6.0, 7.0, 8.0], 0), 1);
        assert_eq!(ring.frame_at(2), (5.0, 6.0));
        assert_eq!(ring.push(&[9.0, 9.0], 0), 0, "full");
        assert_eq!(ring.frame_at(2), (5.0, 6.0), "not overwritten");
    }

    #[test]
    fn ring_generation_flush_and_stale_pushes() {
        let mut ring = RingBuffer::new(4);
        assert_eq!(ring.push(&[1.0, 1.0], 7), 0, "stale generation dropped");
        assert_eq!(ring.push(&[1.0, 1.0], 0), 1);
        ring.flush(10, 2);
        assert_eq!(ring.start_frame(), 10);
        assert_eq!(ring.len_frames(), 0);
        assert_eq!(ring.generation(), 2);
        assert_eq!(ring.frame_at(10), (0.0, 0.0), "empty window");
        assert_eq!(ring.push(&[9.0, 9.0], 0), 0, "pre-flush generation stale");
        assert_eq!(ring.push(&[9.0, 9.0], 2), 1);
        assert_eq!(ring.frame_at(10), (9.0, 9.0));
        assert_eq!(ring.frame_at(9), (0.0, 0.0), "before window is silence");
    }

    #[test]
    fn ring_sample_at_interpolates_and_fades_at_tail() {
        let mut ring = RingBuffer::new(4);
        assert_eq!(ring.push(&[0.0, 0.0, 10.0, 20.0], 0), 2);
        assert_eq!(ring.sample_at(0.0), (0.0, 0.0));
        assert_eq!(ring.sample_at(0.5), (5.0, 10.0), "midpoint per channel");
        assert_eq!(ring.sample_at(1.0), (10.0, 20.0));
        assert_eq!(ring.sample_at(1.5), (5.0, 10.0), "fades into EOF silence");
        assert_eq!(ring.sample_at(2.0), (0.0, 0.0), "past last frame");
        assert_eq!(ring.sample_at(-1.0), (0.0, 0.0));
        assert_eq!(ring.sample_at(f64::NAN), (0.0, 0.0));
    }

    #[test]
    fn ring_prune_eof_and_wrap() {
        let mut ring = RingBuffer::new(3);
        for i in 0..7u64 {
            let value = i as f32;
            assert_eq!(ring.push(&[value, value * 10.0], ring.generation()), 1);
            assert_eq!(ring.frame_at(i), (value, value * 10.0), "wrap frame {i}");
            ring.prune_before(i + 1);
            assert_eq!(ring.frame_at(i), (0.0, 0.0), "pruned frame {i}");
            assert_eq!(ring.len_frames(), 0);
        }
        // EOF discipline: stale generation cannot set it, current can.
        ring.set_eof(99);
        assert!(!ring.is_eof());
        let gen = ring.generation();
        ring.set_eof(gen);
        assert!(ring.is_eof());
        ring.flush(0, gen + 1);
        assert!(!ring.is_eof(), "flush clears EOF");
    }

    #[test]
    fn ring_zero_capacity_sanitizes() {
        let mut ring = RingBuffer::new(0);
        assert_eq!(ring.capacity_frames(), 1);
        assert_eq!(ring.push(&[1.0, 2.0, 3.0, 4.0], 0), 1);
        assert_eq!(ring.frame_at(0), (1.0, 2.0));
    }

    // --- Handle lifecycle without a device ----------------------------------

    #[test]
    fn handle_no_source_state_transitions() {
        fn assert_send<T: Send>() {}
        assert_send::<AudioPreviewHandle>();

        let mut handle = AudioPreviewHandle::new();
        assert!(!handle.is_loaded());
        assert!(!handle.is_playing());
        assert_eq!(handle.position_sec(), 0.0);
        assert_eq!(handle.duration_sec(), 0.0);
        assert_eq!(handle.status_text(), "Audio: no source loaded");
        assert!(handle.drain_events().is_empty());
        assert_eq!(handle.underrun_count(), 0);
        assert_eq!(handle.device_name(), None);

        // Seek with no source: position stays 0, still paused.
        handle.seek(5.0);
        assert_eq!(handle.position_sec(), 0.0);
        assert!(!handle.is_playing());

        // Play with no source: typed refusal, still paused at 0.
        match handle.play() {
            Err(AudioPreviewError::InvalidSource(_)) => {}
            other => panic!("expected InvalidSource, got {other:?}"),
        }
        assert!(!handle.is_playing());
        assert_eq!(handle.position_sec(), 0.0);

        // Pause/stop/rate/volume with no source: no panics, no state.
        handle.pause();
        handle.stop();
        assert_eq!(handle.position_sec(), 0.0);
        handle.set_rate(2.0);
        handle.set_volume(0.5);
        handle.set_rate(f64::NAN);
        handle.set_volume(f32::NAN);
        assert!(!handle.is_playing());
        assert_eq!(handle.position_sec(), 0.0);
        assert_eq!(handle.status_text(), "Audio: no source loaded");
    }

    #[test]
    fn handle_load_missing_wav_emits_engine_error_without_device() {
        let mut handle = AudioPreviewHandle::new();
        handle.load_wav(Path::new("definitely-missing-preview-audio-t1480.wav"));
        // Validation happens on the worker before any cpal work, so
        // this outcome is deterministic on device-less CI runners.
        let events = collect_until(&mut handle, 3_000, |event| {
            matches!(event, PreviewAudioEvent::EngineError(_))
        });
        let message = events.iter().find_map(|event| match event {
            PreviewAudioEvent::EngineError(message) => Some(message.clone()),
            _ => None,
        });
        let message = message.expect("EngineError event drained");
        assert!(
            message.contains("definitely-missing-preview-audio-t1480.wav"),
            "{message}"
        );
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, PreviewAudioEvent::StreamError(_))),
            "no cpal work attempted for a missing file: {events:?}"
        );
        assert!(!handle.is_loaded());
        assert!(!handle.is_playing());
        assert_eq!(handle.position_sec(), 0.0);
        assert_eq!(handle.duration_sec(), 0.0);
        assert!(
            handle.status_text().starts_with("Audio unavailable:"),
            "{}",
            handle.status_text()
        );
        assert!(handle.drain_events().is_empty(), "event consumed once");
    }

    #[test]
    fn handle_load_source_missing_ffmpeg_emits_engine_error() {
        let mut handle = AudioPreviewHandle::new();
        handle.load_source(
            Path::new("definitely-missing-ffmpeg-t1480"),
            Path::new("whatever.wav"),
        );
        let events = collect_until(&mut handle, 3_000, |event| {
            matches!(event, PreviewAudioEvent::EngineError(_))
        });
        let message = events.iter().find_map(|event| match event {
            PreviewAudioEvent::EngineError(message) => Some(message.clone()),
            _ => None,
        });
        let message = message.expect("EngineError event drained");
        assert!(message.contains("ffmpeg not found"), "{message}");
        assert!(!handle.is_loaded());
        assert_eq!(handle.position_sec(), 0.0);
    }

    #[test]
    fn handle_reverse_rate_latches_label_but_stays_paused() {
        let mut handle = AudioPreviewHandle::new();
        handle.set_rate(-2.0);
        assert!(!handle.is_playing());
        assert_eq!(handle.position_sec(), 0.0);
        assert_eq!(handle.status_text(), "Audio: reverse shuttle silent");
        handle.set_rate(1.0);
        assert_eq!(handle.status_text(), "Audio: no source loaded");
    }

    // --- F-02 flush/reposition + callback gate re-check ---------------------

    #[test]
    fn flush_and_reposition_updates_ring_and_shared_together() {
        let ring = RingShared::new(4);
        let shared = SharedState::new();
        {
            let mut guard = lock_mutex(&ring.inner);
            assert_eq!(guard.push(&[1.0, 1.0, 2.0, 2.0], 0), 2);
        }
        shared.set_position_frames(1.0);
        shared.ended.store(true, Ordering::SeqCst);

        ring.flush_and_reposition(10, 4, 10.0, &shared);

        let guard = lock_mutex(&ring.inner);
        assert_eq!(guard.start_frame(), 10);
        assert_eq!(guard.generation(), 4);
        assert_eq!(guard.len_frames(), 0);
        assert_eq!(shared.position_frames(), 10.0);
        assert!(!shared.ended.load(Ordering::SeqCst));
    }

    #[test]
    fn queued_callback_rechecks_gate_inside_ring_lock() {
        // F-02 regression: a callback that passed the outer gate and
        // queued on the ring lock while stop/seek closed the gate
        // must bail to silence without storing a stale position.
        for close_gate in ["playing", "ended"] {
            let ring = Arc::new(RingShared::new(16));
            let shared = Arc::new(SharedState::new());
            shared.playing.store(true, Ordering::SeqCst);
            shared.wav_rate.store(48_000, Ordering::SeqCst);
            shared.total_frames.store(48_000, Ordering::SeqCst);
            {
                let mut guard = lock_mutex(&ring.inner);
                let mut samples = Vec::new();
                for _ in 0..16 {
                    samples.push(0.5);
                    samples.push(0.5);
                }
                assert_eq!(guard.push(&samples, 0), 16);
            }
            // Hold the ring lock so the render thread passes the
            // outer (pre-lock) gate and queues on the lock.
            let guard = lock_mutex(&ring.inner);
            let ring_cb = ring.clone();
            let shared_cb = shared.clone();
            let render = std::thread::spawn(move || {
                let mut data = vec![0.0f32; 32];
                let mut loudness = LoudnessSubblockAccumulator::new(48_000);
                render_output_block::<f32>(
                    &mut data,
                    &ring_cb,
                    &shared_cb,
                    &mut loudness,
                    2,
                    48_000,
                );
                data
            });
            std::thread::sleep(Duration::from_millis(100));
            if close_gate == "playing" {
                shared.playing.store(false, Ordering::SeqCst);
            } else {
                shared.ended.store(true, Ordering::SeqCst);
            }
            drop(guard);
            let data = render.join().expect("render thread joined");
            assert!(
                data.iter().all(|sample| *sample == 0.0),
                "{close_gate}: queued callback must render silence, got {data:?}"
            );
            assert_eq!(
                shared.position_frames(),
                0.0,
                "{close_gate}: queued callback must not store a stale position"
            );
        }
    }

    // --- A1 preview meter tap (T2841) ---------------------------------------

    fn assert_meter_approx(actual: f32, expected: f32, tol: f32) {
        assert!(
            (actual - expected).abs() <= tol,
            "{actual} != {expected} +- {tol}"
        );
    }

    /// SharedState + ring loaded with 16 constant (0.4, -0.2) frames,
    /// playing (optionally), master gain 0.5 -- the render-tap rig.
    fn meter_test_shared(playing: bool) -> (Arc<RingShared>, Arc<SharedState>) {
        let ring = Arc::new(RingShared::new(16));
        let shared = Arc::new(SharedState::new());
        shared.playing.store(playing, Ordering::SeqCst);
        shared.wav_rate.store(48_000, Ordering::SeqCst);
        shared.total_frames.store(16, Ordering::SeqCst);
        shared.volume_bits.store(0.5f32.to_bits(), Ordering::SeqCst);
        {
            let mut guard = lock_mutex(&ring.inner);
            let mut samples = Vec::new();
            for _ in 0..16 {
                samples.push(0.4);
                samples.push(-0.2);
            }
            assert_eq!(guard.push(&samples, 0), 16);
        }
        (ring, shared)
    }

    #[test]
    fn meter_sine_goldens_peak_and_rms() {
        // Period-4 quadrature sine, amplitude 0.5: exact goldens
        // (peak 0.5, rms 0.5/sqrt(2)).
        let mut meter = PeakRmsMeter::new();
        let mut block = Vec::new();
        for i in 0..400 {
            let v = [0.0f32, 0.5, 0.0, -0.5][i % 4];
            block.push(v);
            block.push(v);
        }
        meter.add_block(&block);
        let (peak_l, peak_r, rms_l, rms_r) = meter.snapshot();
        assert_eq!((peak_l, peak_r), (0.5, 0.5));
        assert_meter_approx(rms_l, 0.35355339, 1e-6);
        assert_meter_approx(rms_r, 0.35355339, 1e-6);

        // True 1 kHz sine, amplitude 0.8, 4800 frames (100 whole
        // cycles): sampled peak just under 0.8, rms = 0.8/sqrt(2).
        let mut meter = PeakRmsMeter::new();
        let mut block = Vec::new();
        for i in 0..4800u32 {
            let v = (0.8
                * (2.0 * std::f64::consts::PI * 1000.0 * i as f64 / 48_000.0).sin()) as f32;
            block.push(v);
            block.push(v);
        }
        meter.add_block(&block);
        let (peak_l, _peak_r, rms_l, _rms_r) = meter.snapshot();
        assert!(
            (0.7982..=0.8001).contains(&peak_l),
            "sampled sine peak {peak_l} must hug 0.8"
        );
        assert_meter_approx(rms_l, 0.56568542, 1e-3);
    }

    #[test]
    fn meter_silence_and_stereo_independence() {
        // Fresh meter + empty/odd blocks: silence, no frames.
        let mut meter = PeakRmsMeter::new();
        assert_eq!(meter.snapshot(), (0.0, 0.0, 0.0, 0.0));
        meter.add_block(&[]);
        meter.add_block(&[0.9]); // trailing unpaired sample: no frame
        assert_eq!(meter.frames_since_snapshot(), 0);
        assert_eq!(meter.snapshot(), (0.0, 0.0, 0.0, 0.0));

        // All-zero block stays silent on both channels.
        let mut meter = PeakRmsMeter::new();
        meter.add_block(&[0.0; 200]);
        assert_eq!(meter.snapshot(), (0.0, 0.0, 0.0, 0.0));

        // Left-only constant DC: right channel untouched.
        let mut meter = PeakRmsMeter::new();
        let mut block = Vec::new();
        for _ in 0..100 {
            block.push(0.25);
            block.push(0.0);
        }
        meter.add_block(&block);
        assert_eq!(meter.snapshot(), (0.25, 0.0, 0.25, 0.0));
    }

    #[test]
    fn meter_snapshot_consume_clears_window() {
        let mut meter = PeakRmsMeter::new();
        let mut loud = Vec::new();
        for i in 0..100 {
            let v = [0.0f32, 0.5, 0.0, -0.5][i % 4];
            loud.push(v);
            loud.push(v);
        }
        meter.add_block(&loud);
        let (peak_l, _, rms_l, _) = meter.snapshot();
        assert_eq!(peak_l, 0.5);
        assert_meter_approx(rms_l, 0.35355339, 1e-6);
        assert_eq!(meter.frames_since_snapshot(), 0, "window consumed");

        // Immediate re-take: RMS window cleared (0.0); peak is the
        // held peak decayed by zero added audio (unchanged).
        assert_eq!(meter.snapshot(), (0.5, 0.5, 0.0, 0.0));

        // A quiet block after the take measures only itself (rms
        // 0.1, not a blend with the previous loud window); the held
        // peak still dominates, decayed by just 10 frames of audio.
        let mut quiet = Vec::new();
        for _ in 0..10 {
            quiet.push(0.1);
            quiet.push(0.1);
        }
        meter.add_block(&quiet);
        let (peak_l, _, rms_l, _) = meter.snapshot();
        assert_meter_approx(rms_l, 0.1, 1e-6);
        assert!(
            peak_l > 0.499 && peak_l < 0.5,
            "held peak decayed by 10 frames: {peak_l}"
        );
    }

    #[test]
    fn meter_peak_decay_by_added_audio_time() {
        let mut meter = PeakRmsMeter::new();
        let mut block = Vec::new();
        for _ in 0..4800 {
            block.push(0.5);
            block.push(0.5);
        }
        meter.add_block(&block);
        assert_eq!(meter.snapshot().0, 0.5);

        // 12,000 silent frames = 0.25 s added audio = one tau:
        // held peak falls to 0.5 * e^-1, rms reads silence.
        meter.add_block(&vec![0.0; 24_000]);
        let (peak_l, peak_r, rms_l, rms_r) = meter.snapshot();
        assert_meter_approx(peak_l, 0.18393972, 1e-6);
        assert_meter_approx(peak_r, 0.18393972, 1e-6);
        assert_eq!((rms_l, rms_r), (0.0, 0.0));

        // Another tau of quiet: 0.5 * e^-2.
        meter.add_block(&vec![0.0; 24_000]);
        assert_meter_approx(meter.snapshot().0, 0.06766764, 1e-6);
    }

    #[test]
    fn meter_sanitizes_non_finite_like_voiceover() {
        // add_block path: NaN -> 0, +/-inf -> +/-full scale (the
        // voiceover `rms_level_f32` rule), frames still counted.
        let mut meter = PeakRmsMeter::new();
        meter.add_block(&[f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0.25]);
        let (peak_l, peak_r, rms_l, rms_r) = meter.snapshot();
        assert_eq!((peak_l, peak_r), (1.0, 1.0));
        assert_meter_approx(rms_l, std::f32::consts::FRAC_1_SQRT_2, 1e-6); // sqrt((0+1)/2)
        assert_meter_approx(rms_r, 0.72886899, 1e-6); // sqrt((1+0.0625)/2)

        // Callback stats path: NaN peak -> 0, negative peak ->
        // magnitude, NaN/negative energies -> silence.
        let mut meter = PeakRmsMeter::new();
        meter.add_block_stats(f32::NAN, -0.75, f64::NAN, -4.0, 4);
        assert_eq!(meter.snapshot(), (0.0, 0.75, 0.0, 0.0));

        // Zero-frame publish is a no-op.
        let mut meter = PeakRmsMeter::new();
        meter.add_block_stats(1.0, 1.0, 10.0, 10.0, 0);
        assert_eq!(meter.snapshot(), (0.0, 0.0, 0.0, 0.0));
    }

    #[test]
    fn meter_multiple_blocks_accumulate_and_reset_clears() {
        let mut meter = PeakRmsMeter::new();
        let mut block_a = Vec::new();
        for _ in 0..100 {
            block_a.push(0.6);
            block_a.push(0.0);
        }
        let mut block_b = Vec::new();
        for _ in 0..300 {
            block_b.push(0.0);
            block_b.push(0.3);
        }
        meter.add_block(&block_a);
        meter.add_block(&block_b);
        assert_eq!(meter.frames_since_snapshot(), 400);
        let (peak_l, peak_r, rms_l, rms_r) = meter.snapshot();
        assert_eq!((peak_l, peak_r), (0.6, 0.3));
        assert_meter_approx(rms_l, 0.3, 1e-6); // sqrt(100*0.36/400)
        assert_meter_approx(rms_r, 0.25980762, 1e-6); // sqrt(300*0.09/400)

        // reset() drops the held peak too (unlike snapshot decay).
        meter.add_block(&block_a);
        meter.reset();
        assert_eq!(meter.frames_since_snapshot(), 0);
        assert_eq!(meter.snapshot(), (0.0, 0.0, 0.0, 0.0));
    }

    #[test]
    fn meter_tap_measures_post_gain_render_and_publishes_nothing_when_gated() {
        // Playing: ring (0.4, -0.2) at master gain 0.5 renders
        // (0.2, -0.1); the tap must measure the POST-gain values.
        let (ring, shared) = meter_test_shared(true);
        let mut data = vec![0.0f32; 32];
        let mut loudness = LoudnessSubblockAccumulator::new(48_000);
        render_output_block::<f32>(&mut data, &ring, &shared, &mut loudness, 2, 48_000);
        assert_meter_approx(data[0], 0.2, 1e-6);
        assert_meter_approx(data[1], -0.1, 1e-6);
        assert_eq!(shared.preview_meter_frames_since_snapshot(), 16);
        let (peak_l, peak_r, rms_l, rms_r) = shared.take_preview_meter_snapshot();
        assert_meter_approx(peak_l, 0.2, 1e-6);
        assert_meter_approx(peak_r, 0.1, 1e-6);
        assert_meter_approx(rms_l, 0.2, 1e-6);
        assert_meter_approx(rms_r, 0.1, 1e-6);
        assert_eq!(shared.preview_meter_frames_since_snapshot(), 0);

        // Gated (paused): silence out, nothing published.
        let (ring, shared) = meter_test_shared(false);
        let mut data = vec![0.0f32; 32];
        let mut loudness = LoudnessSubblockAccumulator::new(48_000);
        render_output_block::<f32>(&mut data, &ring, &shared, &mut loudness, 2, 48_000);
        assert!(data.iter().all(|sample| *sample == 0.0));
        assert_eq!(shared.preview_meter_frames_since_snapshot(), 0);
        assert_eq!(shared.take_preview_meter_snapshot(), (0.0, 0.0, 0.0, 0.0));
    }

    #[test]
    fn meter_reset_on_flush_and_reposition() {
        // A1 generation discipline: seek/load/stop flushes drop any
        // pre-seek window + held peak with the ring flush.
        let (ring, shared) = meter_test_shared(true);
        lock_mutex(&shared.preview_meter).add_block(&[0.9, 0.8, 0.9, 0.8]);
        assert_eq!(shared.preview_meter_frames_since_snapshot(), 2);

        ring.flush_and_reposition(0, 7, 0.0, &shared);

        assert_eq!(shared.preview_meter_frames_since_snapshot(), 0);
        assert_eq!(shared.take_preview_meter_snapshot(), (0.0, 0.0, 0.0, 0.0));
    }

    // --- A2 loudness tap (T2854) ---------------------------------------------

    /// Stereo sine fixture mirroring `loudness_meter`'s own test helper.
    fn loudness_sine(
        peak: f64,
        seconds: f64,
        sample_rate_hz: u32,
        freq_hz: f64,
        left_only: bool,
    ) -> Vec<f32> {
        let frames = (seconds * sample_rate_hz as f64).round() as usize;
        let mut out = Vec::with_capacity(frames * 2);
        for n in 0..frames {
            let v = (peak
                * (2.0 * std::f64::consts::PI * freq_hz * n as f64 / sample_rate_hz as f64)
                    .sin()) as f32;
            out.push(v);
            out.push(if left_only { 0.0 } else { v });
        }
        out
    }

    fn assert_loudness_close(actual: f64, expected: f64, tol: f64, what: &str) {
        assert!(
            (actual - expected).abs() <= tol,
            "{what}: actual {actual} expected {expected} (tol {tol})"
        );
    }

    /// Reconstruct a meter snapshot purely from accumulator triples:
    /// sub-block energies `(l+r)/frames`, momentary = mean of last 4,
    /// short-term likewise over 30 (with the meter's absolute-gate
    /// rule), integrated via the meter's own `gated_loudness` over
    /// rolling 400 ms block energies. This is exactly the bookkeeping
    /// the parent's `push_energies` entry must replicate.
    fn snapshot_from_triples(
        triples: &[LoudnessSubblock],
    ) -> crate::loudness_meter::LoudnessSnapshot {
        use crate::loudness_meter::{
            energy_to_lufs, gated_loudness, lufs_to_energy, ABSOLUTE_GATE_LUFS,
        };
        let energies: Vec<f64> = triples
            .iter()
            .map(|(sum_l, sum_r, frames)| (sum_l + sum_r) / *frames as f64)
            .collect();
        let mean_last = |n: usize| -> f64 {
            if energies.len() < n {
                0.0
            } else {
                energies[energies.len() - n..].iter().sum::<f64>() / n as f64
            }
        };
        let momentary = if energies.len() >= 4 {
            energy_to_lufs(mean_last(4))
        } else {
            f64::NEG_INFINITY
        };
        let short_mean = mean_last(30);
        let short_term = if energies.len() >= 30
            && short_mean > lufs_to_energy(ABSOLUTE_GATE_LUFS)
        {
            energy_to_lufs(short_mean)
        } else {
            f64::NEG_INFINITY
        };
        let mut blocks = Vec::new();
        for end in 4..=energies.len() {
            blocks.push(energies[end - 4..end].iter().sum::<f64>() / 4.0);
        }
        crate::loudness_meter::LoudnessSnapshot {
            momentary,
            short_term,
            integrated: gated_loudness(&blocks),
        }
    }

    #[test]
    fn loudness_accumulator_matches_push_block_on_sine() {
        // -23 dBFS-peak stereo 1 kHz sine, 4 s (the meter's golden
        // fixture): accumulator triples must reproduce its snapshot.
        let peak = 10f64.powf(-23.0 / 20.0);
        let signal = loudness_sine(peak, 4.0, 48_000, 1000.0, false);
        let mut acc = LoudnessSubblockAccumulator::new(48_000);
        assert_eq!(acc.sample_rate_hz(), 48_000);
        assert_eq!(acc.subblock_len_frames(), 4800);
        let triples = acc.add_interleaved(&signal);
        assert_eq!(triples.len(), 40, "4 s = 40 completed 100 ms sub-blocks");
        assert!(triples.iter().all(|&(_, _, frames)| frames == 4800));
        assert_eq!(acc.open_subblock_frames(), 0);

        let mut meter = crate::loudness_meter::LoudnessMeter::new(48_000);
        meter.push_block(&signal);
        let expected = meter.snapshot();
        let actual = snapshot_from_triples(&triples);
        assert_loudness_close(actual.momentary, expected.momentary, 1e-6, "momentary");
        assert_loudness_close(actual.short_term, expected.short_term, 1e-6, "short-term");
        assert_loudness_close(
            actual.integrated.expect("acc integrated"),
            expected.integrated.expect("meter integrated"),
            1e-6,
            "integrated",
        );
        // And both sit on the -23 LUFS golden (meter test tolerance).
        assert_loudness_close(actual.momentary, -23.0, 0.5, "golden -23 LUFS");

        // Chunk-split invariance: framing via process_frame in odd
        // chunks yields bit-identical triples (sequential per frame).
        let mut chunked = LoudnessSubblockAccumulator::new(48_000);
        let mut chunked_triples: Vec<LoudnessSubblock> = Vec::new();
        let mut at_frames = 0usize;
        let mut k = 0usize;
        let sizes = [1usize, 7, 1024, 4800, 12345, 3, 999];
        while at_frames * 2 < signal.len() {
            let frames = sizes[k % sizes.len()];
            k += 1;
            let start = at_frames * 2;
            let end = ((at_frames + frames) * 2).min(signal.len());
            for pair in signal[start..end].chunks_exact(2) {
                if let Some(sub) = chunked.process_frame(pair[0], pair[1]) {
                    chunked_triples.push(sub);
                }
            }
            at_frames = end / 2;
        }
        assert_eq!(chunked_triples, triples);
        assert_eq!(chunked_triples.len(), 40);
    }

    #[test]
    fn loudness_accumulator_channel_separation_and_silence() {
        // Left-only sine: right sums stay exactly zero (no channel
        // leak/swap), left sums positive; combined snapshot still
        // matches a meter fed the same signal.
        let peak = 10f64.powf(-23.0 / 20.0);
        let signal = loudness_sine(peak, 1.0, 48_000, 1000.0, true);
        let mut acc = LoudnessSubblockAccumulator::new(48_000);
        let triples = acc.add_interleaved(&signal);
        assert_eq!(triples.len(), 10);
        assert!(triples.iter().all(|&(sum_l, sum_r, _)| sum_l > 0.0 && sum_r == 0.0));
        let mut meter = crate::loudness_meter::LoudnessMeter::new(48_000);
        meter.push_block(&signal);
        assert_loudness_close(
            snapshot_from_triples(&triples).momentary,
            meter.snapshot().momentary,
            1e-6,
            "left-only momentary",
        );

        // Silence and non-finite samples are silence, like the meter
        // (NaN/+/-inf -> 0, NOT clamped to full scale).
        let mut acc = LoudnessSubblockAccumulator::new(48_000);
        let mut junk = Vec::with_capacity(48_000);
        for _ in 0..24_000 {
            junk.push(f32::NAN);
            junk.push(f32::INFINITY);
        }
        let triples = acc.add_interleaved(&junk);
        assert_eq!(triples.len(), 5);
        assert!(triples.iter().all(|&(sum_l, sum_r, _)| sum_l == 0.0 && sum_r == 0.0));
        assert_eq!(snapshot_from_triples(&triples).momentary, f64::NEG_INFINITY);
        // Zero rate sanitizes to the default, like the meter.
        assert_eq!(
            LoudnessSubblockAccumulator::new(0).sample_rate_hz(),
            crate::loudness_meter::DEFAULT_SAMPLE_RATE_HZ
        );
        assert_eq!(
            LoudnessSubblockAccumulator::new(0).subblock_len_frames(),
            4800
        );
    }

    #[test]
    fn loudness_mailbox_drain_drop_oldest_and_clear() {
        let mut mailbox = LoudnessMailbox::new();
        assert_eq!(mailbox.capacity(), LOUDNESS_MAILBOX_CAPACITY_SUBBLOCKS);
        assert!(mailbox.is_empty());
        assert_eq!(mailbox.take(), Vec::<LoudnessSubblock>::new());

        // Publish capacity + 5 distinct triples: oldest 5 drop.
        for i in 0..(LOUDNESS_MAILBOX_CAPACITY_SUBBLOCKS + 5) {
            mailbox.publish_one((i as f64, 0.0, 4800));
        }
        assert_eq!(mailbox.len(), LOUDNESS_MAILBOX_CAPACITY_SUBBLOCKS);
        assert_eq!(mailbox.dropped_subblocks(), 5, "overflow counted honestly");
        let drained = mailbox.take();
        assert_eq!(drained.len(), LOUDNESS_MAILBOX_CAPACITY_SUBBLOCKS);
        assert_eq!(drained.first().map(|t| t.0), Some(5.0), "FIFO, oldest surviving first");
        assert_eq!(drained.last().map(|t| t.0), Some(68.0));
        assert!(mailbox.is_empty());
        assert_eq!(mailbox.take(), Vec::<LoudnessSubblock>::new(), "drain empties");
        assert_eq!(mailbox.dropped_subblocks(), 5, "take does not reset the counter");

        // frames == 0 triples are never queued/counted.
        mailbox.publish_one((9.0, 9.0, 0));
        assert!(mailbox.is_empty());
        assert_eq!(mailbox.dropped_subblocks(), 5);

        // clear() is the generation reset: queue + counter zeroed.
        mailbox.publish_one((1.0, 2.0, 4800));
        mailbox.clear();
        assert!(mailbox.is_empty());
        assert_eq!(mailbox.dropped_subblocks(), 0);
    }

    #[test]
    fn loudness_flush_clears_mailbox_and_accumulator_generation() {
        let ring = RingShared::new(16);
        let shared = SharedState::new();
        let gen0 = shared.loudness_generation();
        shared.publish_loudness_subblocks(gen0, &[(1.0, 2.0, 4800)], 0);
        assert_eq!(shared.take_loudness_subblocks(), vec![(1.0, 2.0, 4800)]);
        shared.publish_loudness_subblocks(gen0, &[(3.0, 4.0, 4800)], 0);

        // Accumulator synced to gen0 with a loud half-open sub-block.
        let mut acc = LoudnessSubblockAccumulator::new(48_000);
        assert!(acc.sync_generation(gen0), "fresh accumulator resets");
        assert!(!acc.sync_generation(gen0), "same generation: no reset");
        for _ in 0..100 {
            assert!(acc.process_frame(0.9, 0.9).is_none());
        }
        assert_eq!(acc.open_subblock_frames(), 100);

        // Flush: mailbox cleared, generation bumped.
        ring.flush_and_reposition(0, 7, 0.0, &shared);
        let gen1 = shared.loudness_generation();
        assert_ne!(gen1, gen0);
        assert!(shared.take_loudness_subblocks().is_empty(), "pre-seek triples dropped");
        assert_eq!(shared.loudness_dropped_subblocks(), 0);

        // Stale-generation publish is rejected inside the mailbox lock.
        shared.publish_loudness_subblocks(gen0, &[(9.0, 9.0, 4800)], 3);
        assert!(shared.take_loudness_subblocks().is_empty());
        assert_eq!(shared.loudness_dropped_subblocks(), 0);
        // Current-generation publish lands.
        shared.publish_loudness_subblocks(gen1, &[(5.0, 6.0, 4800)], 0);
        assert_eq!(shared.take_loudness_subblocks(), vec![(5.0, 6.0, 4800)]);

        // Accumulator reset on sync: filter tail from the loud partial
        // block must not leak into the next (silent) sub-block.
        assert!(acc.sync_generation(gen1), "generation change resets");
        assert_eq!(acc.open_subblock_frames(), 0);
        let triples = acc.add_interleaved(&vec![0.0f32; 4800 * 2]);
        assert_eq!(triples, vec![(0.0, 0.0, 4800)]);
    }

    #[test]
    fn loudness_render_publishes_completed_subblock_and_gated_publishes_nothing() {
        // 4800-frame stereo sine at unity gain renders one completed
        // 100 ms sub-block into the mailbox; a paused render of the
        // same rig publishes nothing (accumulator unfed).
        let build = |playing: bool| -> (Arc<RingShared>, Arc<SharedState>, Vec<f32>) {
            let ring = Arc::new(RingShared::new(96_000));
            let shared = Arc::new(SharedState::new());
            shared.playing.store(playing, Ordering::SeqCst);
            shared.wav_rate.store(48_000, Ordering::SeqCst);
            shared.total_frames.store(48_000, Ordering::SeqCst);
            shared.volume_bits.store(1.0f32.to_bits(), Ordering::SeqCst);
            let signal = loudness_sine(0.5, 1.0, 48_000, 1000.0, false);
            {
                let mut guard = lock_mutex(&ring.inner);
                assert_eq!(guard.push(&signal[..4800 * 2], 0), 4800);
            }
            (ring, shared, signal)
        };

        let (ring, shared, signal) = build(true);
        let mut acc = LoudnessSubblockAccumulator::new(48_000);
        let mut data = vec![0.0f32; 4800 * 2];
        render_output_block::<f32>(&mut data, &ring, &shared, &mut acc, 2, 48_000);
        // Rendered samples equal the ring signal at step 1, gain 1.
        assert_eq!(&data[..], &signal[..4800 * 2]);
        let triples = shared.take_loudness_subblocks();
        assert_eq!(triples.len(), 1, "one 100 ms sub-block published");
        assert_eq!(triples[0].2, 4800);
        assert!(triples[0].0 > 0.0 && triples[0].1 > 0.0);
        // The published sums equal the pure accumulator's first triple
        // for the same samples (post-gain, same frames).
        let mut pure = LoudnessSubblockAccumulator::new(48_000);
        let expected = pure.add_interleaved(&signal[..4800 * 2]);
        assert_eq!(triples, expected);
        assert!(shared.take_loudness_subblocks().is_empty(), "drain empties");

        let (ring, shared, _signal) = build(false);
        let mut acc = LoudnessSubblockAccumulator::new(48_000);
        let mut data = vec![0.0f32; 4800 * 2];
        render_output_block::<f32>(&mut data, &ring, &shared, &mut acc, 2, 48_000);
        assert!(data.iter().all(|s| *s == 0.0), "gated render is silence");
        assert!(shared.take_loudness_subblocks().is_empty(), "gated publishes nothing");
        assert_eq!(acc.open_subblock_frames(), 0);
    }

    // --- F-03 bounded reply waits -------------------------------------------

    #[test]
    fn engine_reply_failure_names_timeout_and_disconnect() {
        assert_eq!(REPLY_TIMEOUT, Duration::from_secs(2));
        for op in ["play", "seek", "stop"] {
            let message = engine_reply_failure(op, &mpsc::RecvTimeoutError::Timeout);
            assert!(message.contains("timed out"), "{op}: {message}");
            assert!(message.contains(op), "{op}: {message}");
        }
        // Live sender that never sends: deterministic Timeout.
        let (_tx, rx) = mpsc::channel::<()>();
        match rx.recv_timeout(Duration::from_millis(10)) {
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            other => panic!("expected Timeout, got {other:?}"),
        }
        // Dropped sender: deterministic Disconnected.
        let (tx, rx) = mpsc::channel::<()>();
        drop(tx);
        match rx.recv_timeout(Duration::from_millis(10)) {
            Err(mpsc::RecvTimeoutError::Disconnected) => {}
            other => panic!("expected Disconnected, got {other:?}"),
        }
        let message = engine_reply_failure("play", &mpsc::RecvTimeoutError::Disconnected);
        assert!(message.contains("stopped unexpectedly"), "{message}");
    }

    // --- F-04 guarded render + F-05 stream-error latch ----------------------

    #[test]
    fn guarded_render_silence_on_panic_and_latches_once() {
        let failed = AtomicBool::new(false);
        let slot: Mutex<Option<String>> = Mutex::new(None);

        // Normal path: render output preserved, nothing latched.
        let mut buf = vec![0.0f32; 4];
        guarded_render::<f32, _>(&mut buf, &failed, &slot, |data: &mut [f32]| {
            for sample in data.iter_mut() {
                *sample = 0.5;
            }
        });
        assert_eq!(buf, vec![0.5f32; 4]);
        assert!(!failed.load(Ordering::SeqCst));
        assert!(lock_mutex(&slot).is_none());

        // Panic path (the panic lines in test output are expected):
        // partial writes and pre-existing samples are fully silenced,
        // the failure latches, and the slot records the message once.
        let mut buf = vec![0.25f32; 4];
        guarded_render::<f32, _>(&mut buf, &failed, &slot, |data: &mut [f32]| {
            data[0] = 0.9;
            panic!("fake render boom");
        });
        assert_eq!(buf, vec![0.0f32; 4], "panic must silence the whole block");
        assert!(failed.load(Ordering::SeqCst));
        assert_eq!(lock_mutex(&slot).as_deref(), Some(CALLBACK_PANIC_MESSAGE));

        // Drain like `poll_events` does, WITHOUT a stream rebuild:
        // the latch still suppresses the render (no second panic)
        // and any second recording.
        let drained = {
            let mut guard = lock_mutex(&slot);
            guard.take()
        };
        assert_eq!(drained.as_deref(), Some(CALLBACK_PANIC_MESSAGE));
        let invoked = AtomicBool::new(false);
        let mut buf = vec![0.75f32; 2];
        guarded_render::<f32, _>(&mut buf, &failed, &slot, |data: &mut [f32]| {
            invoked.store(true, Ordering::SeqCst);
            for sample in data.iter_mut() {
                *sample = 1.0;
            }
        });
        assert!(
            !invoked.load(Ordering::SeqCst),
            "latched render must be skipped"
        );
        assert_eq!(buf, vec![0.0f32; 2]);
        assert!(lock_mutex(&slot).is_none(), "no repeated panic recording");

        // Per-format silence is the converted zero, not f32's: u8 -> 128.
        let failed_u8 = AtomicBool::new(false);
        let slot_u8: Mutex<Option<String>> = Mutex::new(None);
        let mut buf_u8 = vec![0u8; 3];
        guarded_render::<u8, _>(&mut buf_u8, &failed_u8, &slot_u8, |data: &mut [u8]| {
            data[0] = 7;
            panic!("fake u8 render boom");
        });
        assert_eq!(buf_u8, vec![128u8; 3], "u8 silence is the U8 offset zero");
        assert!(failed_u8.load(Ordering::SeqCst));
    }

    #[test]
    fn stream_error_latch_first_wins_and_skips_format_when_full() {
        let slot: Mutex<Option<String>> = Mutex::new(None);
        latch_stream_error_once(&slot, || "first".to_string());
        assert_eq!(lock_mutex(&slot).as_deref(), Some("first"));

        // Slot occupied: the lock-check returns before formatting at
        // all (F-05: no format/allocation behind the slot lock).
        let formatted = AtomicBool::new(false);
        latch_stream_error_once(&slot, || {
            formatted.store(true, Ordering::SeqCst);
            "second".to_string()
        });
        assert!(!formatted.load(Ordering::SeqCst));
        assert_eq!(
            lock_mutex(&slot).as_deref(),
            Some("first"),
            "first error wins"
        );
    }

    // --- Hardware smoke (manual only) ---------------------------------------

    #[test]
    #[ignore = "needs an audio output device: manual verification only (MIGRATION 3.9.5); CI runners may have none"]
    fn audio_preview_hardware_smoke_manual_only() {
        let path = std::env::temp_dir().join(format!(
            "openreel-preview-audio-smoke-{}.wav",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        {
            let spec = hound::WavSpec {
                channels: 2,
                sample_rate: 48_000,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            };
            let mut writer = hound::WavWriter::create(&path, spec).expect("write smoke wav");
            for i in 0..14_400u32 {
                let phase = i as f32 * 2.0 * std::f32::consts::PI * 1_000.0 / 48_000.0;
                let value = (phase.sin() * 8000.0) as i16;
                writer.write_sample(value).expect("left sample");
                writer.write_sample(value).expect("right sample");
            }
            writer.finalize().expect("finalize smoke wav");
        }

        let mut handle = AudioPreviewHandle::new();
        handle.set_volume(0.25);
        handle.load_wav(&path);
        let events = collect_until(&mut handle, 5_000, |event| {
            matches!(event, PreviewAudioEvent::Loaded { .. })
        });
        assert!(
            events
                .iter()
                .any(|event| matches!(event, PreviewAudioEvent::Loaded { .. })),
            "Loaded expected, got {events:?}"
        );
        match handle.play() {
            Ok(()) => {
                std::thread::sleep(Duration::from_millis(300));
                handle.pause();
                assert!(!handle.is_playing());
                handle.stop();
                assert_eq!(handle.position_sec(), 0.0);
            }
            Err(
                AudioPreviewError::NoDevice(_)
                | AudioPreviewError::UnsupportedConfig(_)
                | AudioPreviewError::Stream(_),
            ) => {
                // Typed device miss on a runner-grade machine: fine.
            }
            Err(other) => panic!("unexpected play error: {other:?}"),
        }
        let rest = handle.drain_events();
        assert!(
            !rest
                .iter()
                .any(|event| matches!(event, PreviewAudioEvent::EngineError(_))),
            "no engine errors: {rest:?}"
        );
        drop(handle);
        let _ = std::fs::remove_file(&path);
    }
}
