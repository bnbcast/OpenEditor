//! Continuous decode pump (T686): one long-lived ffmpeg process streams
//! raw RGBA frames for the preview pane, replacing the per-frame ffmpeg
//! spawns in `preview.rs` while playing: `PreviewPane` drives it via
//! `sync_pump`/`start_pump`/`poll_pump` there, but the `app.rs` embed
//! still forces the pane's `playing` false each frame, so in-app display
//! falls back to those per-frame grabs.
//!
//! How it works:
//! - [`FramePump::start`] spawns a supervisor thread via
//!   `std::thread::Builder` (so a failed thread spawn is a recoverable
//!   [`PlaybackError::Spawn`] instead of a panic) and blocks only until
//!   that thread reports ffmpeg itself spawned. The supervisor spawns
//!   ffmpeg inside its own thread, mirroring how `preview.rs` spawns
//!   ffmpeg inside its grab worker.
//! - The supervisor owns the ffmpeg `Child` and polls it with
//!   `try_wait` every ~10 ms, exactly like
//!   `grab_frame_rgba_with_crop_timed` in `preview.rs`: when the shared
//!   `Arc<AtomicBool>` cancel flag is set it kills and reaps the child.
//!   There is deliberately no total timeout (unlike the one-frame grab
//!   timeout in `preview.rs`): a pump's lifetime is the stream itself,
//!   bounded by EOF, [`FramePump::stop`], or drop.
//! - ffmpeg's stdout is read by a reader thread in exact
//!   `width * height * 4` chunks (`read_exact`); a partial trailing
//!   chunk at EOF is dropped. Frames go over a bounded sync channel so
//!   a slow consumer applies backpressure to ffmpeg instead of queueing
//!   unbounded frames in memory.
//! - ffmpeg's stderr is drained concurrently by a thread that keeps
//!   only a bounded tail (converted with the same ~1600-char collapsed
//!   tail handling as `preview.rs`), so a chatty ffmpeg cannot deadlock
//!   on a full pipe or grow memory without bound. The tail is exposed
//!   via [`FramePump::stderr_tail`] once the pump ends.
//! - Observability: the reader thread maintains atomic counters
//!   ([`FramePump::stats`]/[`PumpStats`]) for frames/bytes successfully
//!   sent and for a frame discarded when the receiver hangs up
//!   mid-stream (the one `frames_dropped_stale` case; the bounded
//!   channel blocks the reader when full rather than dropping, and
//!   stale frames the consumer drains in `poll_latest` were already
//!   counted as emitted). The reader also stamps the time of the
//!   last successful send, which backs the stall-surfacing pair
//!   [`FramePump::is_stalled`]/[`FramePump::stall_duration`]: an
//!   alive supervisor whose child has gone silent for longer than
//!   a threshold ([`PUMP_STALL_THRESHOLD`] by default) is reported
//!   stalled — surfacing only, never an automatic kill (see the
//!   const for the policy basis).
//!
//! [`FramePump::poll_latest`] drains the channel to the newest frame,
//! dropping stale ones — the display-side counterpart of the coalescing
//! `preview.rs` does while a grab is in flight. `PumpedFrame::pts_sec`
//! is relative to the first pumped frame (`index / fps`); each frame also
//! carries the config's sanitised `start_sec` (stamped by the reader at
//! emission), so [`PumpedFrame::absolute_pts_sec`] is the approximate
//! absolute media time (`start_sec + pts_sec`; the input seek lands at
//! or after `start_sec` — see [`build_decode_args`]) without the caller
//! having to reach back into the pump's config.
//!
//! Looping ([`PumpLoopMode::Repeat`]) is deliberately *not* handled in
//! the reader/supervisor: the ffmpeg process simply reaches EOF and the
//! stream ends. Instead the integrator drives it at the `FramePump`
//! level — when `poll_latest` yields `None` (channel drained) and
//! [`FramePump::is_alive`] is `false` and
//! [`needs_restart_on_eof`] agrees for the config's mode, call
//! [`FramePump::restart_with_same_config`] to start a fresh pump with
//! the same config/program (decoding again from `config.start_sec`).
//! [`FramePump::restart_with_same_config`] only replaces the running
//! pump after the new one has started successfully; on failure the old
//! pump (its receiver, config and stderr tail) is left untouched.
//! Seek-by-restart is [`FramePump::restart_at`]: the same success-only
//! swap, but the replacement decodes from a new sanitised `start_sec`
//! ([`FramePumpConfig::with_start_sec`]) instead of the current one.
//!
//! Status / what remains:
//! - `PreviewPane` (`preview.rs`) is wired up: its `sync_pump`/
//!   `start_pump`/`poll_pump` (re)start the pump on source/seek changes,
//!   pace pumped frames against the playhead clock, and upload the
//!   newest RGBA as a texture each egui frame. The `app.rs` embed still
//!   forces the pane's `playing` false (`central_preview_ui`), so in the
//!   full app the pane stays paused and display uses the grab fallback;
//!   enabling the pump in-app would need that embed to stop forcing
//!   `playing` false (without double-advancing the canonical transport).
//! - Audio is out of scope: the pump is video-only (`-an`); lip-sync /
//!   an audio clock would be a separate stream from the app side.
//! - `pts_sec` assumes the constant `fps` in [`FramePumpConfig`]; VFR
//!   sources would need real timestamps from ffmpeg (not parsed here).

use std::error::Error;
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, sync_channel, Receiver, Sender, SyncSender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Largest width/height a pump config is clamped to (sanitised).
pub const MAX_DIMENSION: u32 = 8192;
/// Frame rate used when a config's `fps` is not finite or outside
/// `0.0 < fps <= 240.0`.
pub const DEFAULT_FPS: f64 = 30.0;
/// Upper bound on one decoded RGBA frame's byte size (512 MiB).
/// [`frame_bytes`] returns `None` above this.
pub const MAX_FRAME_BYTES: usize = 512 * 1024 * 1024;
/// Capacity of the bounded frame channel between the reader thread and
/// the consumer: when full, the reader blocks and ffmpeg stalls on the
/// stdout pipe (backpressure) instead of frames queueing in memory.
pub const PUMP_CHANNEL_CAPACITY: usize = 4;
/// Default frame-silence budget for stall surfacing
/// ([`FramePump::is_stalled`]): an alive pump that has emitted no
/// frame for *longer than* this is reported stalled.
///
/// The pump is long-lived by design and exempt from any absolute
/// timeout (`RUNNER-TIMEOUT-POLICY` §2.4 pump row #24; stall
/// surfacing is the deferred §8 P3 product decision, with no
/// policy value specified there). This 5 s default is therefore a
/// documented local choice: normal playback emits frames at
/// >= 10 fps, so 5 s of silence is > 50 missed frames — a hung
/// decode child spinning without output, rather than buffering.
/// Surfacing only: a stalled result never kills or stops the pump
/// by itself (the integrator decides via
/// [`stop`](FramePump::stop)/restart), and exactly-at-threshold
/// silence is not yet a stall (strictly-greater comparison).
pub const PUMP_STALL_THRESHOLD: Duration = Duration::from_secs(5);

/// Poll interval when waiting on the ffmpeg child (mirrors
/// `preview.rs`'s `FFMPEG_POLL_INTERVAL`).
const FFMPEG_POLL_INTERVAL: Duration = Duration::from_millis(10);
/// How much recent stderr the drain thread retains before converting it
/// to a tail string (bounds memory for a long-running pump).
const STDERR_KEEP_BYTES: usize = 64 * 1024;

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// Why a [`FramePump`] could not be started.
#[derive(Debug, Clone, PartialEq)]
pub enum PlaybackError {
    /// ffmpeg (or a worker thread needed to run it) could not be spawned.
    Spawn(String),
    /// The supplied config/program is unusable before any spawn attempt.
    InvalidConfig(String),
    /// One frame would exceed [`MAX_FRAME_BYTES`].
    FrameTooLarge,
}

impl fmt::Display for PlaybackError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Spawn(msg) => write!(f, "failed to start playback decode pump: {msg}"),
            Self::InvalidConfig(msg) => {
                write!(f, "invalid playback pump configuration: {msg}")
            }
            Self::FrameTooLarge => {
                write!(f, "frame size exceeds the {MAX_FRAME_BYTES}-byte cap")
            }
        }
    }
}

impl Error for PlaybackError {}

// ---------------------------------------------------------------------------
// Configuration (pure helpers)
// ---------------------------------------------------------------------------

/// Sanitised frame rate: the value when finite and `0.0 < fps <= 240.0`,
/// otherwise [`DEFAULT_FPS`]. Note out-of-band rates fall back to the
/// default rather than clamping to the band edge.
fn sanitize_fps(fps: f64) -> f64 {
    if fps.is_finite() && fps > 0.0 && fps <= 240.0 {
        fps
    } else {
        DEFAULT_FPS
    }
}

/// Sanitised start/seek position: finite and positive values pass
/// through, everything else (negative, NaN, infinite) becomes `0.0`.
fn sanitize_start(sec: f64) -> f64 {
    if sec.is_finite() && sec > 0.0 {
        sec
    } else {
        0.0
    }
}

/// Sanitised dimension: clamped into `1..=MAX_DIMENSION` (so `0` becomes
/// `1` and anything above the cap becomes the cap).
fn sanitize_dim(dim: u32) -> u32 {
    dim.clamp(1, MAX_DIMENSION)
}

/// Sanitised `-vf` chain: `'\n'`/`'\r'` characters are stripped and the
/// result is trimmed; an empty result (blank/whitespace/newline-only
/// input) becomes `None`, expressing "no extra filter". The chain is
/// expected to come from internal filter builders (e.g.
/// `effects::ffmpeg_filter_chain`), not free-form user text, so no
/// other characters are rejected — stripping only the line-break
/// characters keeps a stray newline from ever splitting the filter
/// description or a log line, while commas/colons/parens that make up
/// a real ffmpeg filter graph pass through untouched.
fn sanitize_vf_chain(chain: &str) -> Option<String> {
    let cleaned: String = chain.chars().filter(|c| *c != '\n' && *c != '\r').collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// [`sanitize_vf_chain`] for an optional chain: `None` stays `None`.
fn sanitize_vf_chain_opt(chain: Option<&str>) -> Option<String> {
    chain.and_then(sanitize_vf_chain)
}

/// Whether a pump that reaches EOF should be restarted so the stream
/// loops. [`Off`](PumpLoopMode::Off) is the default (and the only
/// behaviour before this field existed): EOF just ends the pump.
/// [`Repeat`](PumpLoopMode::Repeat) does not make the reader loop
/// internally — see [`needs_restart_on_eof`] /
/// [`FramePump::restart_with_same_config`] for the integrator-driven
/// restart it enables, which re-decodes from `config.start_sec`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PumpLoopMode {
    /// Play once to EOF, then stop (default).
    #[default]
    Off,
    /// On EOF, restart the pump with the same config (integrator-driven
    /// via [`FramePump::restart_with_same_config`]).
    Repeat,
}

/// What to decode: `source` at `width`x`height`, assumed constant
/// `fps`, starting near `start_sec`. Fields are stored raw; callers
/// (and [`build_decode_args`]/[`FramePump::start`] internally) work with
/// the [`sanitized`](FramePumpConfig::sanitized) copy. `loop_mode` is
/// appended after the original fields, so existing field order/meaning
/// is unchanged; external struct-literal constructions must now name it
/// (e.g. `loop_mode: PumpLoopMode::Off`). `vf_chain` is appended after
/// `loop_mode` likewise: external literals must name it too (e.g.
/// `vf_chain: None` — the default from the `config_for_source*`
/// constructors, which reproduces the baseline decode argv exactly),
/// while `Some(chain)` appends the chain after the `scale=...` segment
/// inside the single `-vf` element (see [`build_decode_args`] /
/// [`with_vf_chain`](FramePumpConfig::with_vf_chain)).
#[derive(Debug, Clone, PartialEq)]
pub struct FramePumpConfig {
    pub source: PathBuf,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub start_sec: f64,
    pub loop_mode: PumpLoopMode,
    pub vf_chain: Option<String>,
}

impl FramePumpConfig {
    /// A copy with clamped dimensions (`1..=8192`), a sane frame rate
    /// (finite, `0.0 < fps <= 240.0`, else 30), a finite
    /// non-negative start, and a sanitised `vf_chain` (see
    /// `sanitize_vf_chain`: `'\n'`/`'\r'` stripped, trimmed, blank
    /// becomes `None`). The source path is unchanged — an empty path
    /// is rejected by [`FramePump::start`] instead, since there is no
    /// sensible replacement value for it.
    pub fn sanitized(&self) -> Self {
        Self {
            source: self.source.clone(),
            width: sanitize_dim(self.width),
            height: sanitize_dim(self.height),
            fps: sanitize_fps(self.fps),
            start_sec: sanitize_start(self.start_sec),
            // No sanitising needed: the enum has no invalid values.
            loop_mode: self.loop_mode,
            vf_chain: sanitize_vf_chain_opt(self.vf_chain.as_deref()),
        }
    }

    /// A sanitised copy starting at `start_sec`: the new start is
    /// sanitised with the same rule as [`sanitized`](Self::sanitized)
    /// (finite and positive passes through, everything else — negative,
    /// `NaN`, infinite, `-0.0` — becomes `0.0`), and every other field
    /// comes from the sanitised copy too. `source` and `loop_mode` are
    /// preserved; `self` is unchanged.
    pub fn with_start_sec(&self, start_sec: f64) -> Self {
        let mut config = self.sanitized();
        config.start_sec = sanitize_start(start_sec);
        config
    }

    /// A sanitised copy with `vf_chain` set from `chain` (consuming
    /// builder form): the chain is sanitised with the same rule as
    /// [`sanitized`](Self::sanitized) — `'\n'`/`'\r'` stripped and the
    /// result trimmed, with an empty/blank result becoming `None` so
    /// the baseline decode argv is reproduced exactly — and every
    /// other field comes from the sanitised copy too. `source`,
    /// dimensions, `fps`, `start_sec` and `loop_mode` are preserved.
    /// The chain is expected from internal filter builders, not
    /// free-form user text (see `sanitize_vf_chain`).
    pub fn with_vf_chain(self, chain: impl Into<String>) -> Self {
        let mut config = self.sanitized();
        config.vf_chain = sanitize_vf_chain(&chain.into());
        config
    }

    /// Stable fingerprint of the sanitised `vf_chain` for restart
    /// debouncing: `0` when there is no chain (`None`, or a blank
    /// chain that sanitises to `None`), otherwise a 64-bit FNV-1a
    /// hash (offset basis `0xcbf29ce484222325`, prime
    /// `0x100000001b3`) over the sanitised chain's bytes. Equal
    /// (sanitised) chains always fingerprint equal — across repeated
    /// calls and process restarts — and different chains in practice
    /// fingerprint differently, so an integrator can cheaply skip a
    /// pump restart when only this is unchanged. It is a hash, not an
    /// equality proof: pair it with exact comparison if a collision
    /// must be ruled out.
    pub fn vf_chain_fingerprint(&self) -> u64 {
        let Some(chain) = sanitize_vf_chain_opt(self.vf_chain.as_deref()) else {
            return 0;
        };
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for byte in chain.as_bytes() {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        hash
    }

    /// Non-looping config for `source` at `width`x`height`: associated
    /// form of the free `config_for_source` convenience constructor
    /// (see it for the sanitising rules), with [`PumpLoopMode::Off`].
    pub fn config_for_source(
        source: impl AsRef<Path>,
        width: u32,
        height: u32,
        fps: f64,
        start_sec: f64,
    ) -> Self {
        config_for_source_with_loop_mode(
            source.as_ref(),
            width,
            height,
            fps,
            start_sec,
            PumpLoopMode::Off,
        )
    }

    /// Looping config for `source` at `width`x`height`: associated form
    /// of the free `config_for_source_looping` convenience constructor
    /// (see it for the sanitising rules), with [`PumpLoopMode::Repeat`].
    pub fn config_for_source_looping(
        source: impl AsRef<Path>,
        width: u32,
        height: u32,
        fps: f64,
        start_sec: f64,
    ) -> Self {
        config_for_source_with_loop_mode(
            source.as_ref(),
            width,
            height,
            fps,
            start_sec,
            PumpLoopMode::Repeat,
        )
    }

    /// Suggested decode dimensions for a `source_w`x`source_h` source:
    /// associated form of the free `suggested_dimensions` helper (see
    /// it for the cap, aspect and zero-dimension rules).
    pub fn suggested_dimensions(
        source_w: u32,
        source_h: u32,
        max_dimension: u32,
    ) -> (u32, u32) {
        suggested_dimensions_capped(source_w, source_h, max_dimension)
    }
}

/// Shared core of the `config_for_source*` convenience constructors:
/// build the raw config and return its [`FramePumpConfig::sanitized`]
/// copy with `loop_mode` as given.
fn config_for_source_with_loop_mode(
    source: &Path,
    width: u32,
    height: u32,
    fps: f64,
    start_sec: f64,
    loop_mode: PumpLoopMode,
) -> FramePumpConfig {
    FramePumpConfig {
        source: source.to_path_buf(),
        width,
        height,
        fps,
        start_sec,
        loop_mode,
        vf_chain: None,
    }
    .sanitized()
}

/// Convenience constructor for preview/app integrators: a sanitised
/// [`FramePumpConfig`] decoding `source` at `width`x`height`, assumed
/// constant `fps`, from `start_sec`, with [`PumpLoopMode::Off`] (play
/// once to EOF).
///
/// Equivalent to building the struct literal and calling
/// [`FramePumpConfig::sanitized`]: `source` is copied via
/// `source.as_ref().to_path_buf()` and otherwise unchanged (an empty
/// path is preserved here and rejected later by [`FramePump::start`]),
/// dimensions are clamped to `1..=MAX_DIMENSION`, `fps` falls back to
/// [`DEFAULT_FPS`] when not finite and in `0.0 < fps <= 240.0`, and
/// `start_sec` becomes `0.0` unless finite and positive. Any
/// `AsRef<Path>` works (`&str`, `String`, `&Path`, `PathBuf`, ...).
/// Also available as [`FramePumpConfig::config_for_source`].
pub fn config_for_source(
    source: impl AsRef<Path>,
    width: u32,
    height: u32,
    fps: f64,
    start_sec: f64,
) -> FramePumpConfig {
    FramePumpConfig::config_for_source(source, width, height, fps, start_sec)
}

/// Convenience constructor for preview/app integrators: like
/// [`config_for_source`], but with [`PumpLoopMode::Repeat`] so an
/// EOF-ended pump is restarted for looping by the integrator via
/// [`needs_restart_on_eof`] / [`FramePump::restart_with_same_config`].
/// Also available as [`FramePumpConfig::config_for_source_looping`].
pub fn config_for_source_looping(
    source: impl AsRef<Path>,
    width: u32,
    height: u32,
    fps: f64,
    start_sec: f64,
) -> FramePumpConfig {
    FramePumpConfig::config_for_source_looping(source, width, height, fps, start_sec)
}

/// Shared core of [`suggested_dimensions`] /
/// [`FramePumpConfig::suggested_dimensions`]; see the free function
/// for the rules.
fn suggested_dimensions_capped(
    source_w: u32,
    source_h: u32,
    max_dimension: u32,
) -> (u32, u32) {
    if source_w == 0 || source_h == 0 {
        return (0, 0);
    }
    // Effective per-axis cap: min(max_dimension, MAX_DIMENSION), with
    // max_dimension == 0 meaning "no per-call cap" (MAX_DIMENSION alone).
    let cap = if max_dimension == 0 {
        MAX_DIMENSION
    } else {
        max_dimension.min(MAX_DIMENSION)
    };
    // Single aspect-preserving scale factor, never above 1.0 (no upscale).
    let scale = (cap as f64 / source_w as f64)
        .min(cap as f64 / source_h as f64)
        .min(1.0);
    let fit = |dim: u32| -> u32 {
        let rounded = (dim as f64 * scale).round();
        if rounded < 1.0 {
            1
        } else if rounded > cap as f64 {
            cap
        } else {
            rounded as u32
        }
    };
    (fit(source_w), fit(source_h))
}

/// Suggested decode dimensions for a source of `source_w`x`source_h`:
/// the source size scaled *down* (never up) to fit a per-axis cap, with
/// aspect preserved, for integrators that must pick a pump size from a
/// probed source size and a maximum dimension.
///
/// Rules:
/// - Effective cap: `min(max_dimension, MAX_DIMENSION)` — the result
///   always fits within both [`MAX_DIMENSION`] (8192) and the
///   `max_dimension` parameter — except that `max_dimension == 0`
///   means "no per-call cap", so the effective cap is `MAX_DIMENSION`
///   alone (source dims are then only scaled down to fit 8192).
/// - Aspect is preserved with a single `f64` scale factor,
///   `min(1.0, cap / source_w, cap / source_h)`, applied to both axes
///   and rounded to nearest (`f64::round`), with a minimum of 1 per
///   axis (a tiny dimension that would round to 0 becomes 1) and a
///   final clamp at the effective cap. When the source already fits
///   the cap the scale is `1.0`, so the source size is returned
///   unchanged (identity; never upscaled towards a larger cap).
/// - Invalid source: if either source dimension is `0`, returns
///   `(0, 0)` as a "no suggestion" sentinel for unknown/probe-failed
///   sizes, rather than inventing a 1px dimension (contrast
///   [`FramePumpConfig::sanitized`], which clamps `0` to `1` for a
///   config). Callers should treat `(0, 0)` as a signal to fall back
///   to their own default size.
///
/// For example `suggested_dimensions(7680, 4320, 1920)` is exactly
/// `(1920, 1080)`, and the portrait `suggested_dimensions(1080, 1920,
/// 720)` is `(405, 720)`. Also available as
/// [`FramePumpConfig::suggested_dimensions`].
pub fn suggested_dimensions(
    source_w: u32,
    source_h: u32,
    max_dimension: u32,
) -> (u32, u32) {
    FramePumpConfig::suggested_dimensions(source_w, source_h, max_dimension)
}

/// Whether an EOF-ended pump should be restarted for looping: only
/// [`PumpLoopMode::Repeat`] with a dead pump (`alive == false`). Pure.
///
/// The integrator (`PreviewPane`) calls this after a poll that yielded
/// no frame: a `None` from [`FramePump::poll_latest`] alone is not EOF
/// (the pump may simply have no new frame yet while alive), so combine
/// it as `needs_restart_on_eof(pump.config().loop_mode, pump.is_alive())`
/// and, when true, call [`FramePump::restart_with_same_config`].
pub fn needs_restart_on_eof(mode: PumpLoopMode, alive: bool) -> bool {
    mode == PumpLoopMode::Repeat && !alive
}

/// Exact byte count of one 8-bit RGBA frame at `width`x`height`, or
/// `None` for zero dimensions, `usize` overflow, or a frame larger than
/// [`MAX_FRAME_BYTES`] (512 MiB). Checked arithmetic throughout.
pub fn frame_bytes(width: u32, height: u32) -> Option<usize> {
    if width == 0 || height == 0 {
        return None;
    }
    let bytes = (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)?;
    if bytes > MAX_FRAME_BYTES {
        None
    } else {
        Some(bytes)
    }
}

// ---------------------------------------------------------------------------
// Playback-rate ladder stepping (pure helpers)
// ---------------------------------------------------------------------------

/// Tolerance for the ladder insertion-point comparisons in
/// [`next_playback_rate`] / [`prev_playback_rate`]: a rung within this
/// distance of `current` reads as the current rung (see those helpers).
const PLAYBACK_RATE_EPSILON: f64 = 1e-9;

/// Sanitised copy of a playback-rate ladder: only finite, strictly
/// positive entries are kept, sorted ascending with exact duplicates
/// removed. The caller's slice is never mutated. Dropping `<= 0.0`
/// matters when reusing the signed shuttle ladder
/// [`crate::transport::SHUTTLE_LADDER`] (`[-8, …, 0, …, 8]`): its
/// positive rungs (`[1, 2, 4, 8]`) survive, its pause/reverse rungs do
/// not — this module steps playback rates, not shuttle direction.
fn sanitize_playback_rate_ladder(ladder: &[f64]) -> Vec<f64> {
    let mut rungs: Vec<f64> = ladder
        .iter()
        .copied()
        .filter(|rung| rung.is_finite() && *rung > 0.0)
        .collect();
    rungs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    rungs.dedup();
    rungs
}

/// Rate returned when the sanitised ladder is empty (documented
/// fallback): a finite `current` passes through unchanged, a
/// non-finite `current` (`NaN`/`±inf`) becomes `1.0`.
fn fallback_rate_for_empty_ladder(current: f64) -> f64 {
    if current.is_finite() {
        current
    } else {
        1.0
    }
}

/// One playback-rate step up `ladder` from `current` (pure). No ladder
/// is defined in this module — the caller supplies one, reusing an
/// existing constant instead of copying values: e.g.
/// [`crate::transport::SHUTTLE_RATE_TIERS`] (`[1.0, 2.0, 4.0]`) or the
/// positive rungs of [`crate::transport::SHUTTLE_LADDER`] (see
/// `sanitize_playback_rate_ladder`).
///
/// `ladder` is sanitised first (finite, `> 0.0`, sorted, deduplicated
/// — see `sanitize_playback_rate_ladder`), so unsorted or dirty input
/// behaves exactly like its clean form. The result is the smallest
/// sanitised rung strictly greater than `current + 1e-9`
/// ([`PLAYBACK_RATE_EPSILON`]), or the last rung when there is none.
/// Consequences: exactly on a rung, next moves one rung up (`1.0` ->
/// `2.0`); between rungs it snaps up (`1.25` -> `2.0`); at or above
/// the top rung it clamps to the last rung; below the first rung it
/// returns the first rung. A `current` within `1e-9` of a rung reads
/// as that rung. `current` is otherwise used as given: a `NaN`
/// current matches no rung (`NaN + 1e-9` compares false against
/// everything), so next clamps to the last rung; `+inf` likewise
/// clamps to the last rung and `-inf` to the first.
///
/// When the sanitised ladder is empty, returns
/// `fallback_rate_for_empty_ladder(current)`: `current` unchanged
/// when finite, `1.0` when non-finite.
pub fn next_playback_rate(current: f64, ladder: &[f64]) -> f64 {
    let rungs = sanitize_playback_rate_ladder(ladder);
    if rungs.is_empty() {
        return fallback_rate_for_empty_ladder(current);
    }
    rungs
        .iter()
        .copied()
        .find(|rung| *rung > current + PLAYBACK_RATE_EPSILON)
        .unwrap_or_else(|| *rungs.last().expect("non-empty ladder"))
}

/// One playback-rate step down `ladder` from `current` (pure); the
/// mirror of [`next_playback_rate`] — see it for ladder sanitising,
/// the caller-supplied-ladder / transport-reuse note, and the
/// empty-ladder fallback, which are identical here.
///
/// The result is the largest sanitised rung strictly less than
/// `current - 1e-9` ([`PLAYBACK_RATE_EPSILON`]), or the first rung
/// when there is none. Consequences: exactly on a rung, prev moves
/// one rung down (`2.0` -> `1.0`); between rungs it snaps down
/// (`1.25` -> `1.0`); at or below the bottom rung it clamps to the
/// first rung; above the last rung it returns the last rung. A
/// `current` within `1e-9` of a rung reads as that rung, and a `NaN`
/// current matches no rung, so prev clamps to the first rung
/// (`+inf` clamps to the last rung, `-inf` to the first).
pub fn prev_playback_rate(current: f64, ladder: &[f64]) -> f64 {
    let rungs = sanitize_playback_rate_ladder(ladder);
    if rungs.is_empty() {
        return fallback_rate_for_empty_ladder(current);
    }
    rungs
        .iter()
        .rev()
        .copied()
        .find(|rung| *rung < current - PLAYBACK_RATE_EPSILON)
        .unwrap_or_else(|| *rungs.first().expect("non-empty ladder"))
}

// ---------------------------------------------------------------------------
// Playback duration labels (pure helpers)
// ---------------------------------------------------------------------------

/// Sanitised frame rate for the playback duration labels below:
/// finite, strictly positive values pass through unchanged, everything
/// else (`0.0`, negative, `NaN`, `±inf`) falls back to [`DEFAULT_FPS`]
/// (30 fps) — the fallback `preview.rs` uses for an invalid fps in its
/// `effective_fps` helper and in `format_program_timecode`, so a bogus
/// rate never divides by zero or renders a nonsensical duration.
/// Deliberately not [`sanitize_fps`]: that is the pump-config band
/// (`0.0 < fps <= 240.0`); these labels are display-only and apply the
/// simpler finite-`> 0.0` rule.
fn sanitize_duration_label_fps(fps: f64) -> f64 {
    if fps.is_finite() && fps > 0.0 {
        fps
    } else {
        DEFAULT_FPS
    }
}

/// `mm:ss.s` duration label for `frames` frames at `fps` (constant
/// frame rate assumed): seconds are `frames / fps` with `fps`
/// sanitised by `sanitize_duration_label_fps` (finite and `> 0.0`
/// passes through, otherwise [`DEFAULT_FPS`], 30 fps — matching the
/// 30 fps invalid-fps fallback in `preview.rs`'s `effective_fps` /
/// `format_program_timecode`), then formatted by delegating to
/// [`crate::preview::format_timecode`] so the label matches every
/// other preview/transport timecode exactly (minutes zero-padded and
/// allowed past 59, tenths rounded as an integer).
///
/// Examples: `0` frames is `"00:00.0"` at any (valid) fps, and
/// `1965` frames at 30 fps (65.5 s) is `"01:05.5"`.
pub fn playback_duration_label(frames: u64, fps: f64) -> String {
    crate::preview::format_timecode(frames as f64 / sanitize_duration_label_fps(fps))
}

/// `-mm:ss.s` time-remaining label from `current_frames` to
/// `total_frames` at `fps`: the remaining frame count
/// (`total_frames.saturating_sub(current_frames)`, so a playhead at or
/// past the end clamps to zero rather than underflowing) labelled
/// via [`playback_duration_label`] — the same
/// [`crate::preview::format_timecode`] delegation and fps sanitising —
/// with a `-` prefix.
///
/// Examples: at 30 fps, `0` of `1965` frames remaining is
/// `"-01:05.5"`, and any `current_frames >= total_frames` is
/// `"-00:00.0"`.
pub fn playback_time_remaining_label(
    current_frames: u64,
    total_frames: u64,
    fps: f64,
) -> String {
    format!(
        "-{}",
        playback_duration_label(total_frames.saturating_sub(current_frames), fps)
    )
}

/// argv for the streaming decode behind [`FramePump::start`], built from
/// the sanitised config. Pure.
///
/// Shape (mirrors `preview.rs::build_frame_args_os`, minus its
/// one-frame limit): `-protocol_whitelist file,pipe` (after `-nostdin`,
/// before `-ss`/`-i`) restricts ffmpeg to the `file`/`pipe` protocols
/// for the input. `-ss <start>` *before* `-i <source>` is ffmpeg
/// input seeking — ffmpeg packet-seeks near `start_sec` and
/// decodes-and-discards to it, so the first pumped frame lands at or
/// just after `start_sec` (fast, but not frame-accurate). The output is
/// scaled to exactly `width`x`height` and written as raw `rgba` to
/// stdout, indefinitely: there is deliberately **no** `-frames:v`
/// limit, so the pump streams until EOF (end of media) or it is stopped.
///
/// When the sanitised config carries a `vf_chain`
/// ([`FramePumpConfig::with_vf_chain`]), it is appended after the
/// `scale=...` segment inside that same single `-vf` element
/// (`scale=W:H,<chain>`; mirroring `preview.rs`'s T1055 composition),
/// so commas inside the chain stay within one argv element and there
/// is never a second `-vf`. `None`/blank yields the baseline argv
/// byte-for-byte.
pub fn build_decode_args(config: &FramePumpConfig) -> Vec<OsString> {
    let config = config.sanitized();
    let s = |v: &str| OsString::from(v);
    let scale = format!("scale={}:{}", config.width, config.height);
    let vf = match config.vf_chain.as_deref() {
        Some(chain) if !chain.is_empty() => format!("{scale},{chain}"),
        _ => scale,
    };
    vec![
        s("-hide_banner"),
        s("-loglevel"),
        s("error"),
        s("-nostdin"),
        s("-protocol_whitelist"),
        s("file,pipe"),
        s("-ss"),
        OsString::from(format!("{:.6}", config.start_sec)),
        s("-i"),
        config.source.as_os_str().to_os_string(),
        s("-map"),
        s("0:v:0"),
        s("-an"),
        s("-sn"),
        s("-dn"),
        s("-vf"),
        OsString::from(vf),
        s("-f"),
        s("rawvideo"),
        s("-pix_fmt"),
        s("rgba"),
        s("-"),
    ]
}

// ---------------------------------------------------------------------------
// Frames
// ---------------------------------------------------------------------------

/// One decoded frame from the pump. `rgba` is exactly
/// `width * height * 4` bytes (the configured size). `pts_sec` is
/// relative to the first pumped frame (`index / fps`); `start_sec` is
/// the sanitised `config.start_sec` of the pump that emitted the frame
/// (stamped by the reader — see [`PumpedFrame::absolute_pts_sec`]).
/// `start_sec` is appended after the original fields, so their order
/// and meaning are unchanged.
#[derive(Debug, Clone, PartialEq)]
pub struct PumpedFrame {
    pub index: u64,
    pub pts_sec: f64,
    pub rgba: Vec<u8>,
    pub start_sec: f64,
}

impl PumpedFrame {
    /// Approximate absolute media time of this frame:
    /// `start_sec + pts_sec`, using the sanitised config start stamped
    /// onto the frame at emission. The input seek lands at or after
    /// `start_sec`, so this is approximate (see [`build_decode_args`]).
    pub fn absolute_pts_sec(&self) -> f64 {
        self.start_sec + self.pts_sec
    }
}

// ---------------------------------------------------------------------------
// Observability
// ---------------------------------------------------------------------------

/// Point-in-time snapshot of a [`FramePump`]'s reader-thread counters
/// and start time, returned by [`FramePump::stats`].
///
/// The three counters are loaded independently, so a snapshot taken
/// while the reader is still running is approximate in the sense that
/// the reader may increment a counter between the loads; once the
/// reader has exited (EOF, cancel or receiver hangup) the values are
/// exact. A restart creates a fresh pump, so counters/start time
/// reset rather than carrying over from the previous stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PumpStats {
    /// Frames successfully sent to the consumer channel by the reader.
    /// This counts frames the consumer later drains as stale in
    /// [`FramePump::poll_latest`] too: they were emitted, even if not
    /// displayed.
    pub frames_emitted: u64,
    /// Frames fully read but discarded because the send failed — the
    /// receiver hung up mid-stream (`stop`, drop, or the consumer
    /// disappearing). This is the sole case counted here: the bounded
    /// sync channel blocks the reader when full instead of dropping,
    /// and a frame discarded because the cancel flag was set (or a
    /// partial trailing frame at EOF) is not counted either. A single
    /// reader therefore adds at most one dropped frame (it exits on
    /// the failed send).
    pub frames_dropped_stale: u64,
    /// Total RGBA bytes of successfully sent frames (successful sends
    /// only, so `frames_emitted * frame_size` for a given pump).
    pub bytes_emitted: u64,
    /// Wall-clock time the pump was started, in unix milliseconds
    /// (stored as a plain `u64` on [`FramePump`]).
    pub started_at_unix_ms: u64,
}

impl PumpStats {
    /// Seconds between `started_at_unix_ms` and `now_unix_ms`,
    /// saturating at `0.0` when `now_unix_ms` is earlier than the
    /// start (clock skew / a `0` "now").
    pub fn uptime_sec(&self, now_unix_ms: u64) -> f64 {
        now_unix_ms.saturating_sub(self.started_at_unix_ms) as f64 / 1_000.0
    }

    /// Average emitted frames per second over the pump's uptime:
    /// `frames_emitted / uptime_sec(now_unix_ms)`, or `0.0` when the
    /// uptime is zero (guarded, never a division by zero).
    pub fn frames_per_second(&self, now_unix_ms: u64) -> f64 {
        let uptime = self.uptime_sec(now_unix_ms);
        if uptime > 0.0 {
            self.frames_emitted as f64 / uptime
        } else {
            0.0
        }
    }
}

/// Sanitised frame rate for the label helpers below: finite values
/// pass through unchanged, while `NaN` and infinities become `0.0`
/// so a label never renders `NaN fps`/`inf fps`. Deliberately *not*
/// [`sanitize_fps`] (the config band, which falls back to
/// [`DEFAULT_FPS`]): stats are observational, so a pump that has
/// not emitted (or has emitted nothing measurable) must read
/// `0 fps`, not `30 fps`.
fn sanitize_label_fps(fps: f64) -> f64 {
    if fps.is_finite() {
        fps
    } else {
        0.0
    }
}

/// One-line `PumpStats` label, exact shape
/// `"{fps:.0} fps · {frames_emitted} frames · {frames_dropped_stale} dropped"`
/// — e.g. `"80 fps · 120 frames · 3 dropped"`.
///
/// Field mapping (the actual [`PumpStats`] fields): the counts are
/// [`PumpStats::frames_emitted`] and [`PumpStats::frames_dropped_stale`]
/// verbatim. `PumpStats` stores no fps field, so the fps segment is
/// the average emitted rate [`PumpStats::frames_per_second`] as of
/// the call (wall-clock `now`), rounded to zero decimal places;
/// [`PumpStats::bytes_emitted`] is not shown and
/// [`PumpStats::started_at_unix_ms`] only drives that average. At
/// zero uptime (or `now` at/before the start) the rate is `0`, and a
/// non-finite rate is sanitised to `0` (see `sanitize_label_fps`).
pub fn pump_stats_label(stats: &PumpStats) -> String {
    pump_stats_label_at(stats, now_unix_ms())
}

/// [`pump_stats_label`] evaluated as of an explicit `now_ms`
/// (deterministic form for integrators/tests with their own clock).
fn pump_stats_label_at(stats: &PumpStats, now_ms: u64) -> String {
    let fps = sanitize_label_fps(stats.frames_per_second(now_ms));
    format!(
        "{fps:.0} fps · {} frames · {} dropped",
        stats.frames_emitted, stats.frames_dropped_stale
    )
}

/// [`pump_stats_label`] with stall surfacing, exact composition: when
/// `stalled` is `false` this is [`pump_stats_label`] unchanged; when
/// `stalled` is `true` it is the stats label plus the suffix
/// `" · Stalled"` — e.g. `"80 fps · 120 frames · 3 dropped · Stalled"`.
/// `stalled` is caller-supplied (typically
/// [`FramePump::is_stalled`] with [`PUMP_STALL_THRESHOLD`]); this
/// helper only formats and never queries or stops a pump.
pub fn pump_health_label(stats: &PumpStats, stalled: bool) -> String {
    pump_health_label_at(stats, stalled, now_unix_ms())
}

/// [`pump_health_label`] evaluated as of an explicit `now_ms`.
fn pump_health_label_at(stats: &PumpStats, stalled: bool, now_ms: u64) -> String {
    let label = pump_stats_label_at(stats, now_ms);
    if stalled {
        format!("{label} · Stalled")
    } else {
        label
    }
}

/// Thread-safe counters shared between a [`FramePump`] and its reader
/// thread: the pump retains one clone of each `Arc<AtomicU64>`, and
/// the supervisor/reader get clones of the same three. Counters are
/// observational only, so `Relaxed` ordering suffices (no other data
/// is synchronised through them).
#[derive(Debug, Clone, Default)]
struct PumpCounters {
    frames_emitted: Arc<AtomicU64>,
    frames_dropped_stale: Arc<AtomicU64>,
    bytes_emitted: Arc<AtomicU64>,
    /// `Instant` of the last successful send (see
    /// [`PumpCounters::record_emitted`]); `None` until the first
    /// frame is emitted. Shared with the owning [`FramePump`] so
    /// it can answer stall queries. Observational only, like the
    /// counters: a poisoned lock simply keeps the previous value.
    last_frame_stamp: Arc<Mutex<Option<Instant>>>,
}

impl PumpCounters {
    fn new() -> Self {
        Self::default()
    }

    fn record_emitted(&self, bytes: u64) {
        self.frames_emitted.fetch_add(1, Ordering::Relaxed);
        self.bytes_emitted.fetch_add(bytes, Ordering::Relaxed);
        // The emit site proper: `pump_reader` calls this only
        // after a successful channel send, so this stamp is the
        // last-emitted time stall detection keys on (not the
        // consumer-side drain in `poll_latest`).
        if let Ok(mut slot) = self.last_frame_stamp.lock() {
            *slot = Some(Instant::now());
        }
    }

    /// Time of the last successful frame emit, if any.
    fn last_frame_at(&self) -> Option<Instant> {
        self.last_frame_stamp.lock().ok().and_then(|slot| *slot)
    }

    fn record_dropped(&self) {
        self.frames_dropped_stale.fetch_add(1, Ordering::Relaxed);
    }

    fn snapshot(&self, started_at_unix_ms: u64) -> PumpStats {
        PumpStats {
            frames_emitted: self.frames_emitted.load(Ordering::Relaxed),
            frames_dropped_stale: self.frames_dropped_stale.load(Ordering::Relaxed),
            bytes_emitted: self.bytes_emitted.load(Ordering::Relaxed),
            started_at_unix_ms,
        }
    }
}

/// Current wall-clock time in unix milliseconds (`0` if the system
/// clock is set before the unix epoch).
fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------
// Stall detection (pure helpers)
// ---------------------------------------------------------------------------

/// Elapsed time from `last` (the last emitted frame) to `now`:
/// `Some(now - last)` when `last` is set and not in the future,
/// `None` when no frame has been emitted yet (`last == None` — a
/// not-yet-started / never-emitted pump has no silence duration)
/// or when `last` is after `now` (clock skew / a stale reading —
/// never reported as a negative or saturating duration).
pub(crate) fn stall_elapsed(last: Option<Instant>, now: Instant) -> Option<Duration> {
    let last = last?;
    if now < last {
        return None;
    }
    Some(now.duration_since(last))
}

/// Whether the frame silence since `last` has expired `threshold`:
/// strictly greater than `threshold` — exactly at the threshold is
/// *not* expired. `None` (no frame emitted yet / not started) and
/// a future `last` (clock skew) are never expired; see
/// [`stall_elapsed`].
pub(crate) fn stall_expired(
    last: Option<Instant>,
    now: Instant,
    threshold: Duration,
) -> bool {
    stall_elapsed(last, now).is_some_and(|elapsed| elapsed > threshold)
}

// ---------------------------------------------------------------------------
// Reader loop (generic over Read for testability)
// ---------------------------------------------------------------------------

/// Read exact `frame_size`-byte chunks from `reader` and send them as
/// [`PumpedFrame`]s until EOF, a read error, the `cancel` flag, or the
/// receiver going away — then return, dropping `tx` and so closing the
/// channel. A partial trailing chunk at EOF is dropped, never padded.
///
/// `cancel` is checked before each read and again before each send, so
/// a fast reader stops promptly when cancelled mid-stream. A reader
/// blocked *inside* `read_exact` is not woken by the flag; in the real
/// pump the supervisor kills ffmpeg, which closes the pipe and ends the
/// read. `fps` is sanitised the same way as in [`FramePumpConfig`];
/// `start_sec` likewise (finite/non-negative, else `0.0`) and is
/// stamped onto every emitted frame as
/// [`PumpedFrame::start_sec`].
///
/// `counters` is incremented once per successful send (emitted frames
/// and their bytes), and once — for the frame that could not be sent —
/// when a send fails because the receiver hung up; see
/// [`PumpStats::frames_dropped_stale`] for exactly what counts. A
/// frame abandoned because `cancel` was set is not counted as dropped.
/// Blocking: call on a worker thread (or directly in tests).
#[allow(clippy::too_many_arguments)]
fn pump_reader<R: Read>(
    mut reader: R,
    frame_size: usize,
    fps: f64,
    start_sec: f64,
    tx: SyncSender<PumpedFrame>,
    cancel: &AtomicBool,
    counters: &PumpCounters,
) {
    if frame_size == 0 {
        return;
    }
    let fps = sanitize_fps(fps);
    let start_sec = sanitize_start(start_sec);
    let mut index: u64 = 0;
    loop {
        if cancel.load(Ordering::SeqCst) {
            break;
        }
        let mut rgba = vec![0u8; frame_size];
        // EOF (incl. a partial trailing frame) or any I/O error ends the
        // stream; whatever partial bytes landed in `rgba` are dropped.
        if reader.read_exact(&mut rgba).is_err() {
            break;
        }
        if cancel.load(Ordering::SeqCst) {
            break;
        }
        let frame = PumpedFrame {
            index,
            pts_sec: index as f64 / fps,
            rgba,
            start_sec,
        };
        let frame_len = frame.rgba.len() as u64;
        if tx.send(frame).is_err() {
            // Receiver hung up mid-stream: this fully-read frame is
            // discarded, the one case counted as dropped (see
            // `PumpStats::frames_dropped_stale`).
            counters.record_dropped();
            break;
        }
        counters.record_emitted(frame_len);
        index = index.saturating_add(1);
    }
}

// ---------------------------------------------------------------------------
// stderr handling (mirrors preview.rs)
// ---------------------------------------------------------------------------

/// Last ~1600 chars of ffmpeg stderr, whitespace-collapsed for one-line
/// errors (same handling as `preview.rs::stderr_tail`).
fn stderr_tail(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let text = text.trim();
    let mut start = text.len().saturating_sub(1600);
    // `start` is a byte index: advance past any multi-byte char it lands
    // inside.
    while start < text.len() && !text.is_char_boundary(start) {
        start += 1;
    }
    let tail = &text[start..];
    tail.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Drain a pipe to EOF, retaining only the last [`STDERR_KEEP_BYTES`]
/// bytes, so a long-running pump's stderr memory stays bounded.
fn drain_stderr_tail<R: Read>(mut reader: R) -> Vec<u8> {
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if buf.len() > STDERR_KEEP_BYTES {
                    let excess = buf.len() - STDERR_KEEP_BYTES;
                    buf.drain(..excess);
                }
            }
            Err(_) => break,
        }
    }
    buf
}

// ---------------------------------------------------------------------------
// Supervisor thread (owns the child; mirrors preview.rs grab worker)
// ---------------------------------------------------------------------------

/// Body of the `openreel-playback-supervisor` thread: spawn ffmpeg,
/// start the stderr-drain and stdout-reader threads, report the child
/// pid (or the spawn error) over `startup_tx`, then poll the child with
/// `try_wait` until it exits or `cancel` is set — killing and reaping
/// it on cancel, exactly like `preview.rs::grab_frame_rgba_with_crop_timed`
/// — and finally join both helper threads. Joining the stderr thread
/// before returning guarantees `stderr_text` holds the tail by the time
/// [`FramePump::is_alive`] reports `false`.
#[allow(clippy::too_many_arguments)]
fn pump_supervisor(
    ffmpeg_program: OsString,
    args: Vec<OsString>,
    frame_size: usize,
    fps: f64,
    start_sec: f64,
    tx: SyncSender<PumpedFrame>,
    counters: PumpCounters,
    cancel: Arc<AtomicBool>,
    stderr_text: Arc<Mutex<String>>,
    startup_tx: Sender<Result<u32, String>>,
) {
    let mut child = match Command::new(&ffmpeg_program)
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        Err(e) => {
            let _ = startup_tx.send(Err(format!(
                "could not run ffmpeg at {}: {e} (set OPENREEL_FFMPEG)",
                Path::new(&ffmpeg_program).display()
            )));
            return;
        }
    };
    let child_pid = child.id();
    let (stdout_pipe, stderr_pipe) = match (child.stdout.take(), child.stderr.take()) {
        (Some(out), Some(err)) => (out, err),
        _ => {
            let _ = child.kill();
            let _ = child.wait();
            let _ = startup_tx.send(Err(
                "ffmpeg stdout/stderr pipe unavailable".to_string(),
            ));
            return;
        }
    };

    // Drain stderr concurrently; otherwise a full pipe buffer would
    // block ffmpeg while we wait for exit (preview.rs drain pattern).
    let stderr_out = Arc::clone(&stderr_text);
    let stderr_handle = match std::thread::Builder::new()
        .name("openreel-playback-stderr".to_string())
        .spawn(move || {
            let bytes = drain_stderr_tail(stderr_pipe);
            if let Ok(mut slot) = stderr_out.lock() {
                *slot = stderr_tail(&bytes);
            }
        }) {
        Ok(handle) => handle,
        Err(e) => {
            let _ = child.kill();
            let _ = child.wait();
            let _ = startup_tx.send(Err(format!(
                "could not spawn playback stderr thread: {e}"
            )));
            return;
        }
    };

    let reader_cancel = Arc::clone(&cancel);
    let reader_handle = match std::thread::Builder::new()
        .name("openreel-playback-reader".to_string())
        .spawn(move || {
            pump_reader(stdout_pipe, frame_size, fps, start_sec, tx, &reader_cancel, &counters)
        })
    {
        Ok(handle) => handle,
        Err(e) => {
            cancel.store(true, Ordering::SeqCst);
            let _ = child.kill();
            let _ = child.wait();
            let _ = stderr_handle.join();
            let _ = startup_tx.send(Err(format!(
                "could not spawn playback reader thread: {e}"
            )));
            return;
        }
    };

    let _ = startup_tx.send(Ok(child_pid));

    // Poll loop mirroring preview.rs: cancel kills + reaps promptly;
    // a `try_wait` error does the same rather than leaking the child.
    loop {
        if cancel.load(Ordering::SeqCst) {
            let _ = child.kill();
            let _ = child.wait();
            break;
        }
        match child.try_wait() {
            Ok(Some(_status)) => break,
            Ok(None) => std::thread::sleep(FFMPEG_POLL_INTERVAL),
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                break;
            }
        }
    }
    // The child is dead/exited, so both pipes are at EOF (stderr) or
    // closed (stdout): the reader finishes via EOF, cancel, or a failed
    // send once the consumer drops its receiver in `stop`.
    let _ = reader_handle.join();
    let _ = stderr_handle.join();
}

// ---------------------------------------------------------------------------
// FramePump
// ---------------------------------------------------------------------------

/// A running decode pump: one ffmpeg child (owned by the supervisor
/// thread), a reader thread streaming [`PumpedFrame`]s over a bounded
/// channel, and the shared cancel flag. Drive it with
/// [`poll_latest`](FramePump::poll_latest) each UI frame; call
/// [`stop`](FramePump::stop) (or just drop it — `Drop` stops it) to
/// kill ffmpeg and join all threads.
pub struct FramePump {
    config: FramePumpConfig,
    /// Retained from [`start`](FramePump::start) so
    /// [`restart_with_same_config`](FramePump::restart_with_same_config)
    /// and [`restart_at`](FramePump::restart_at) can relaunch the
    /// identical program.
    ffmpeg_program: OsString,
    rx: Option<Receiver<PumpedFrame>>,
    handle: Option<JoinHandle<()>>,
    cancel: Arc<AtomicBool>,
    child_pid: Option<u32>,
    stderr_text: Arc<Mutex<String>>,
    /// Reader-thread counters (see [`PumpCounters`]): this pump retains
    /// one clone of each `Arc`, the reader thread holds the others.
    frames_emitted: Arc<AtomicU64>,
    frames_dropped_stale: Arc<AtomicU64>,
    bytes_emitted: Arc<AtomicU64>,
    /// Shared last-emitted-frame stamp (see
    /// `PumpCounters::last_frame_at`): the reader thread sets it
    /// on every successful send, this pump reads it for
    /// [`is_stalled`](FramePump::is_stalled) /
    /// [`stall_duration`](FramePump::stall_duration). Kept
    /// separate from [`stats`](FramePump::stats) — `PumpStats`
    /// is unchanged.
    last_frame_stamp: Arc<Mutex<Option<Instant>>>,
    /// Plain (non-atomic) start time in unix ms, set once in
    /// [`start`](FramePump::start) and read by
    /// [`stats`](FramePump::stats)/[`uptime_sec`](FramePump::uptime_sec).
    started_at_unix_ms: u64,
}

impl FramePump {
    /// Start pumping `config.source` with the ffmpeg binary at
    /// `ffmpeg_program`. Blocks until ffmpeg has spawned (or failed):
    /// the supervisor thread reports the child pid over a startup
    /// channel before entering its poll loop, while thread-spawn
    /// failures surface immediately — so every failure to get a process
    /// going is a [`PlaybackError`] here rather than a silently dead
    /// pump. The first *frame* is not awaited. The config is sanitised
    /// internally; an empty source path or ffmpeg program is
    /// [`PlaybackError::InvalidConfig`] before anything spawns.
    pub fn start(
        config: FramePumpConfig,
        ffmpeg_program: &OsStr,
    ) -> Result<Self, PlaybackError> {
        if config.source.as_os_str().is_empty() {
            return Err(PlaybackError::InvalidConfig(
                "source path is empty".to_string(),
            ));
        }
        if ffmpeg_program.is_empty() {
            return Err(PlaybackError::InvalidConfig(
                "ffmpeg program is empty".to_string(),
            ));
        }
        let config = config.sanitized();
        let frame_size = frame_bytes(config.width, config.height)
            .ok_or(PlaybackError::FrameTooLarge)?;
        let args = build_decode_args(&config);
        let fps = config.fps;
        let start_sec = config.start_sec;

        let (tx, rx) = sync_channel(PUMP_CHANNEL_CAPACITY);
        let cancel = Arc::new(AtomicBool::new(false));
        let stderr_text = Arc::new(Mutex::new(String::new()));
        // Observability counters: created here, retained on the pump
        // (one clone of each `Arc`), and cloned into the
        // supervisor/reader thread.
        let counters = PumpCounters::new();
        let frames_emitted = Arc::clone(&counters.frames_emitted);
        let frames_dropped_stale = Arc::clone(&counters.frames_dropped_stale);
        let bytes_emitted = Arc::clone(&counters.bytes_emitted);
        let last_frame_stamp = Arc::clone(&counters.last_frame_stamp);
        let started_at_unix_ms = now_unix_ms();
        let (startup_tx, startup_rx) = channel();

        let supervisor_cancel = Arc::clone(&cancel);
        let supervisor_stderr = Arc::clone(&stderr_text);
        // One copy for the supervisor thread, one retained on the pump
        // for `restart_with_same_config`.
        let ffmpeg_program = ffmpeg_program.to_os_string();
        let retained_program = ffmpeg_program.clone();
        // `Builder::spawn` (not `thread::spawn`) so a refused thread
        // start is a recoverable error instead of a panic — and no
        // ffmpeg child exists yet at this point, so nothing can leak.
        let handle = std::thread::Builder::new()
            .name("openreel-playback-supervisor".to_string())
            .spawn(move || {
                pump_supervisor(
                    ffmpeg_program,
                    args,
                    frame_size,
                    fps,
                    start_sec,
                    tx,
                    counters,
                    supervisor_cancel,
                    supervisor_stderr,
                    startup_tx,
                );
            })
            .map_err(|e| {
                PlaybackError::Spawn(format!(
                    "could not spawn playback supervisor thread: {e}"
                ))
            })?;

        match startup_rx.recv() {
            Ok(Ok(child_pid)) => Ok(Self {
                config,
                ffmpeg_program: retained_program,
                rx: Some(rx),
                handle: Some(handle),
                cancel,
                child_pid: Some(child_pid),
                stderr_text,
                frames_emitted,
                frames_dropped_stale,
                bytes_emitted,
                last_frame_stamp,
                started_at_unix_ms,
            }),
            Ok(Err(msg)) => {
                let _ = handle.join();
                Err(PlaybackError::Spawn(msg))
            }
            Err(_) => {
                let _ = handle.join();
                Err(PlaybackError::Spawn(
                    "playback supervisor exited during startup".to_string(),
                ))
            }
        }
    }

    /// The sanitised config this pump is running (or ran) with.
    pub fn config(&self) -> &FramePumpConfig {
        &self.config
    }

    /// Pid of the ffmpeg child while running; `None` before startup
    /// completes or after [`stop`](FramePump::stop).
    pub fn child_pid(&self) -> Option<u32> {
        self.child_pid
    }

    /// Collapsed-tail of ffmpeg's stderr, filled in when the pump ends
    /// (empty while running, and when ffmpeg printed nothing). Surface
    /// this when [`poll_latest`](FramePump::poll_latest) dries up with
    /// [`is_alive`](FramePump::is_alive) false, mirroring how
    /// `preview.rs` reports a failed grab.
    pub fn stderr_tail(&self) -> String {
        self.stderr_text
            .lock()
            .map(|slot| slot.clone())
            .unwrap_or_default()
    }

    /// Whether the supervisor thread is still running (i.e. ffmpeg has
    /// not exited and the pump has not been stopped). Once this flips
    /// to `false`, any queued frames are still drainable via
    /// [`poll_latest`](FramePump::poll_latest) until the channel is
    /// exhausted.
    pub fn is_alive(&self) -> bool {
        self.handle
            .as_ref()
            .is_some_and(|handle| !handle.is_finished())
    }

    /// Alias for [`is_alive`](FramePump::is_alive), with exactly its
    /// semantics: `true` while the supervisor thread is still running
    /// (i.e. ffmpeg has not exited and the pump has not been stopped),
    /// `false` once it has finished or no supervisor handle is held.
    /// This is the same supervisor-liveness proxy as `is_alive` — the
    /// supervisor handle's finished state — **not** thread-join state:
    /// it does not join or reap the supervisor thread, and it does not
    /// inspect the reader thread, the frame channel, or the ffmpeg
    /// child directly (the child is owned by the supervisor). See
    /// [`is_alive`](FramePump::is_alive) for the full contract,
    /// including that queued frames remain drainable via
    /// [`poll_latest`](FramePump::poll_latest) after it flips to
    /// `false`.
    pub fn is_running(&self) -> bool {
        self.is_alive()
    }

    /// Shared last-emitted-frame stamp, if a frame has been
    /// emitted yet (updated by the reader thread on every
    /// successful send — see `PumpCounters::record_emitted`).
    fn last_frame_snapshot(&self) -> Option<Instant> {
        // Reuse the counters' getter (the temporary owns clones
        // of the same `Arc`s the reader thread stamps), exactly
        // as `stats()` reuses its snapshot.
        PumpCounters {
            frames_emitted: Arc::clone(&self.frames_emitted),
            frames_dropped_stale: Arc::clone(&self.frames_dropped_stale),
            bytes_emitted: Arc::clone(&self.bytes_emitted),
            last_frame_stamp: Arc::clone(&self.last_frame_stamp),
        }
        .last_frame_at()
    }

    /// When the reader last successfully emitted a frame, or
    /// `None` before the first emit. (This is the stored
    /// `last_frame_at` stamp; [`stats`](FramePump::stats) does
    /// not carry it.)
    pub fn last_frame_at(&self) -> Option<Instant> {
        self.last_frame_snapshot()
    }

    /// How long it has been since the last emitted frame, as of
    /// `now`: `Some(now - last_frame_at)` whenever a frame has
    /// been emitted — the value is the silence duration whether
    /// or not it is a stall, so compare it against a threshold such as
    /// [`PUMP_STALL_THRESHOLD`] yourself, or use
    /// [`is_stalled`](FramePump::is_stalled)), and `None` before
    /// the first emit or when `now` precedes the last emit
    /// (clock skew). Unlike the stall queries this does not gate
    /// on [`is_alive`](FramePump::is_alive): a dead pump's
    /// silence keeps growing, but a dead pump is EOF/error, not
    /// a stall.
    pub fn stall_duration(&self, now: Instant) -> Option<Duration> {
        stall_elapsed(self.last_frame_snapshot(), now)
    }

    /// Whether the pump is stalled as of now: alive (the
    /// supervisor — and thus the ffmpeg child it owns — has not
    /// exited; the pump holds no direct child handle) with no
    /// frame emitted for longer than `threshold`. Uses
    /// [`Instant::now`]; pass [`PUMP_STALL_THRESHOLD`] for the
    /// default budget. A pump that has emitted no frame yet, a
    /// stopped/dead pump, and exactly-at-threshold silence are
    /// never stalled (see `stall_expired`).
    ///
    /// Surfacing only: reporting `true` does not stop or kill
    /// anything — the integrator decides (surface the stderr
    /// tail, then [`stop`](FramePump::stop)/restart).
    pub fn is_stalled(&self, threshold: Duration) -> bool {
        self.is_stalled_with(threshold, Instant::now())
    }

    /// [`is_stalled`](FramePump::is_stalled) evaluated as of an
    /// explicit `now` (deterministic form for integrators with
    /// their own clock, and for tests): alive *and* the silence
    /// since the last emitted frame is strictly longer than
    /// `threshold`.
    pub fn is_stalled_with(&self, threshold: Duration, now: Instant) -> bool {
        self.is_alive() && stall_expired(self.last_frame_snapshot(), now, threshold)
    }

    /// Snapshot of the reader thread's counters
    /// ([`PumpStats::frames_emitted`]/[`PumpStats::bytes_emitted`] per
    /// successful send, [`PumpStats::frames_dropped_stale`] for a frame
    /// discarded when the receiver hung up mid-stream) and this pump's
    /// start time. See [`PumpStats`] for the exact counting rules.
    pub fn stats(&self) -> PumpStats {
        // Reuse the counters' snapshot (the temporary owns clones of
        // the same `Arc`s the reader thread increments).
        PumpCounters {
            frames_emitted: Arc::clone(&self.frames_emitted),
            frames_dropped_stale: Arc::clone(&self.frames_dropped_stale),
            bytes_emitted: Arc::clone(&self.bytes_emitted),
            last_frame_stamp: Arc::clone(&self.last_frame_stamp),
        }
        .snapshot(self.started_at_unix_ms)
    }

    /// Seconds between this pump's start
    /// ([`PumpStats::started_at_unix_ms`]) and `now_unix_ms`,
    /// saturating at `0.0` when `now_unix_ms` is the earlier reading.
    pub fn uptime_sec(&self, now_unix_ms: u64) -> f64 {
        now_unix_ms.saturating_sub(self.started_at_unix_ms) as f64 / 1_000.0
    }

    /// Average emitted frames per second since start:
    /// [`stats`](FramePump::stats)' `frames_emitted` divided by
    /// [`uptime_sec`](FramePump::uptime_sec), or `0.0` at zero uptime
    /// (guarded, never a division by zero).
    pub fn frames_per_second(&self, now_unix_ms: u64) -> f64 {
        let uptime = self.uptime_sec(now_unix_ms);
        if uptime > 0.0 {
            self.stats().frames_emitted as f64 / uptime
        } else {
            0.0
        }
    }

    /// Drain the frame channel to the newest frame, dropping stale
    /// ones. Returns `None` when no new frame has arrived (or the pump
    /// has ended and the queue is exhausted).
    pub fn poll_latest(&mut self) -> Option<PumpedFrame> {
        let rx = self.rx.as_ref()?;
        let mut latest = None;
        let mut disconnected = false;
        loop {
            match rx.try_recv() {
                Ok(frame) => latest = Some(frame),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    disconnected = true;
                    break;
                }
            }
        }
        if disconnected {
            // Queue is drained and the sender is gone; release the
            // receiver so later polls short-circuit to `None`.
            self.rx = None;
        }
        latest
    }

    /// Stop the pump: set the cancel flag (the supervisor kills and
    /// reaps ffmpeg within one poll interval), drop the receiver so a
    /// reader blocked on the bounded channel unblocks, and join the
    /// supervisor thread. Idempotent; also run by `Drop`.
    pub fn stop(&mut self) {
        self.cancel.store(true, Ordering::SeqCst);
        self.rx = None;
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
        self.child_pid = None;
    }

    /// Restart the pump with the exact config (including `loop_mode`
    /// and `start_sec` — the new stream decodes again from there, with
    /// frame indices/`pts_sec` reset) and ffmpeg program retained by
    /// [`start`](FramePump::start). This is the [`PumpLoopMode::Repeat`]
    /// mechanism: the integrator (`PreviewPane`) calls it when
    /// `poll_latest` yields `None`, [`is_alive`](FramePump::is_alive) is
    /// `false`, and [`needs_restart_on_eof`] says the mode wants a
    /// restart — i.e. only once the old stream is fully drained, never
    /// merely because no new frame has arrived yet.
    ///
    /// Replacement is success-only: the new pump is started first into
    /// a temporary, and the old pump is stopped/swapped out only after
    /// that succeeds (so two ffmpeg decoders briefly overlap on
    /// success — an accepted trade for never losing the old handle).
    /// On failure the `Err` is returned and `self` is left completely
    /// untouched — receiver, cancel flag, config and
    /// [`stderr_tail`](FramePump::stderr_tail) all preserved — so the
    /// caller can still surface the old pump's stderr, stop/reap it,
    /// and fall back (e.g. to per-frame grabs) as it would for a dead
    /// pump. A dead (EOF) pump therefore stays dead-but-intact after a
    /// failed restart, rather than being half-replaced.
    pub fn restart_with_same_config(&mut self) -> Result<(), PlaybackError> {
        let new_pump = FramePump::start(self.config.clone(), &self.ffmpeg_program)?;
        self.stop();
        *self = new_pump;
        Ok(())
    }

    /// Restart the pump at a new start offset: the retained source,
    /// dimensions, frame rate, `loop_mode` and ffmpeg program are kept,
    /// and the replacement decodes again from `start_sec` (frame
    /// indices/`pts_sec` reset; the first frame lands at or just after
    /// it — see [`build_decode_args`] on the input seek). This is the
    /// seek-by-restart counterpart of
    /// [`restart_with_same_config`](FramePump::restart_with_same_config)
    /// (which re-decodes from the current `config.start_sec`, e.g. for
    /// [`PumpLoopMode::Repeat`]).
    ///
    /// `start_sec` is sanitised via
    /// [`FramePumpConfig::with_start_sec`] — finite and positive passes
    /// through, negative/`NaN`/infinite becomes `0.0` — so
    /// `restart_at(-1.0)`/`restart_at(f64::NAN)` start from the
    /// beginning on success, and [`config`](FramePump::config) then
    /// reports that sanitised start.
    ///
    /// Replacement is success-only, exactly like
    /// [`restart_with_same_config`](FramePump::restart_with_same_config):
    /// the new pump is started first into a temporary, and this pump
    /// is stopped/swapped out only after that succeeds (so two ffmpeg
    /// decoders briefly overlap on success — an accepted trade for
    /// never losing the old handle). On failure the `Err` is returned
    /// and `self` is left completely untouched — receiver, cancel
    /// flag, config (including the old `start_sec`) and
    /// [`stderr_tail`](FramePump::stderr_tail) all preserved — so the
    /// caller can still surface the old pump's stderr, stop/reap it,
    /// and fall back as it would for a dead pump.
    pub fn restart_at(&mut self, start_sec: f64) -> Result<(), PlaybackError> {
        let new_config = self.config.with_start_sec(start_sec);
        let new_pump = FramePump::start(new_config, &self.ffmpeg_program)?;
        self.stop();
        *self = new_pump;
        Ok(())
    }
}

impl Drop for FramePump {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Free-function form of [`FramePump::is_running`] (itself an alias of
/// [`FramePump::is_alive`]): delegates to `pump.is_running()`, so it
/// carries the same supervisor-liveness-proxy semantics — `true`
/// while the supervisor thread is still running, `false` once it has
/// finished or the pump holds no supervisor handle — and is likewise
/// **not** thread-join state (no join/reap, and no direct check of
/// the reader thread, channel, or ffmpeg child). See
/// [`FramePump::is_alive`] for the full contract.
pub fn pump_is_running(pump: &FramePump) -> bool {
    pump.is_running()
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn config(source: &str, width: u32, height: u32, fps: f64, start_sec: f64) -> FramePumpConfig {
        FramePumpConfig {
            source: PathBuf::from(source),
            width,
            height,
            fps,
            start_sec,
            loop_mode: PumpLoopMode::Off,
            vf_chain: None,
        }
    }

    fn args_strings(config: &FramePumpConfig) -> Vec<String> {
        build_decode_args(config)
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    }

    fn frame(index: u64, byte: u8) -> PumpedFrame {
        PumpedFrame {
            index,
            pts_sec: index as f64 / 25.0,
            rgba: vec![byte; 4],
            start_sec: 0.0,
        }
    }

    /// A `FramePump` backed only by a hand-fed channel (no threads), for
    /// testing `poll_latest`/`is_alive`/`stop` without ffmpeg. Its
    /// retained program is deliberately a missing binary, so
    /// `restart_with_same_config`/`restart_at` exercise the
    /// spawn-failure path (and must leave this pump untouched — see
    /// `restart_with_bogus_program_preserves_old_pump` /
    /// `restart_at_with_bogus_program_preserves_old_pump`).
    fn test_pump(rx: Receiver<PumpedFrame>) -> FramePump {
        FramePump {
            config: config("unused.mp4", 2, 2, 25.0, 0.0),
            ffmpeg_program: OsString::from("openreel-definitely-missing-ffmpeg-t761"),
            rx: Some(rx),
            handle: None,
            cancel: Arc::new(AtomicBool::new(false)),
            child_pid: None,
            stderr_text: Arc::new(Mutex::new(String::new())),
            frames_emitted: Arc::new(AtomicU64::new(0)),
            frames_dropped_stale: Arc::new(AtomicU64::new(0)),
            bytes_emitted: Arc::new(AtomicU64::new(0)),
            last_frame_stamp: Arc::new(Mutex::new(None)),
            started_at_unix_ms: 0,
        }
    }

    fn collect_frames(rx: &Receiver<PumpedFrame>) -> Vec<PumpedFrame> {
        let mut frames = Vec::new();
        loop {
            match rx.try_recv() {
                Ok(frame) => frames.push(frame),
                Err(_) => break,
            }
        }
        frames
    }

    // --- config sanitising -------------------------------------------------

    #[test]
    fn sanitized_clamps_dimensions_to_positive_cap() {
        let clean = config("a.mp4", 640, 360, 25.0, 1.0).sanitized();
        assert_eq!((clean.width, clean.height), (640, 360));

        let zero = config("a.mp4", 0, 0, 25.0, 1.0).sanitized();
        assert_eq!((zero.width, zero.height), (1, 1));

        let over = config("a.mp4", 9000, u32::MAX, 25.0, 1.0).sanitized();
        assert_eq!((over.width, over.height), (MAX_DIMENSION, MAX_DIMENSION));

        let edge = config("a.mp4", 1, MAX_DIMENSION, 25.0, 1.0).sanitized();
        assert_eq!((edge.width, edge.height), (1, MAX_DIMENSION));
    }

    #[test]
    fn sanitized_fps_falls_back_to_default_outside_band() {
        for fps in [0.0, -5.0, f64::NAN, f64::INFINITY, 241.0, 1000.0] {
            assert_eq!(
                config("a.mp4", 2, 2, fps, 0.0).sanitized().fps,
                DEFAULT_FPS,
                "fps {fps}"
            );
        }
        for fps in [0.5, 25.0, 240.0] {
            assert_eq!(config("a.mp4", 2, 2, fps, 0.0).sanitized().fps, fps);
        }
    }

    #[test]
    fn sanitized_start_clamps_to_finite_non_negative() {
        for start in [-1.0, f64::NAN, f64::NEG_INFINITY, f64::INFINITY] {
            assert_eq!(
                config("a.mp4", 2, 2, 25.0, start).sanitized().start_sec,
                0.0,
                "start {start}"
            );
        }
        assert_eq!(config("a.mp4", 2, 2, 25.0, 12.5).sanitized().start_sec, 12.5);
        assert_eq!(config("a.mp4", 2, 2, 25.0, -0.0).sanitized().start_sec, 0.0);
    }

    #[test]
    fn sanitized_does_not_mutate_original_and_keeps_source() {
        let raw = config("dir/a.mp4", 0, 999_999, f64::NAN, -3.0);
        let clean = raw.sanitized();
        assert_eq!(raw.width, 0);
        assert_eq!(raw.height, 999_999);
        assert!(raw.fps.is_nan());
        assert_eq!(raw.start_sec, -3.0);
        assert_eq!(clean.source, PathBuf::from("dir/a.mp4"));
    }

    #[test]
    fn with_start_sec_sanitize_matrix_preserves_other_fields() {
        let mut base = config("dir/a.mp4", 640, 360, 25.0, 5.0);
        base.loop_mode = PumpLoopMode::Repeat;
        for (input, expected) in [
            (-1.0, 0.0),
            (-3.5, 0.0),
            (f64::NAN, 0.0),
            (f64::INFINITY, 0.0),
            (f64::NEG_INFINITY, 0.0),
            (-0.0, 0.0),
            (0.0, 0.0),
            (0.001, 0.001),
            (12.5, 12.5),
            (86_400.0, 86_400.0),
        ] {
            let moved = base.with_start_sec(input);
            assert_eq!(moved.start_sec, expected, "start {input}");
            assert_eq!(moved.source, base.source, "start {input}");
            assert_eq!(
                (moved.width, moved.height, moved.fps),
                (640, 360, 25.0),
                "start {input}"
            );
            assert_eq!(moved.loop_mode, PumpLoopMode::Repeat, "start {input}");
            assert_eq!(base.start_sec, 5.0, "original unchanged for {input}");
        }
        // The sanitised start is what decode/seek would use: a bad
        // input seeks to 0, a valid one to itself.
        let zeroed = args_strings(&base.with_start_sec(-1.0));
        let ss = zeroed.iter().position(|a| a == "-ss").expect("-ss present");
        assert_eq!(zeroed[ss + 1], "0.000000");
        let shifted = args_strings(&base.with_start_sec(12.5));
        let ss = shifted.iter().position(|a| a == "-ss").expect("-ss present");
        assert_eq!(shifted[ss + 1], "12.500000");
    }

    #[test]
    fn with_start_sec_returns_fully_sanitized_copy() {
        // Like `sanitized()`, every field is sanitised in the copy;
        // the original is untouched.
        let dirty = config("a.mp4", 0, 999_999, f64::NAN, -3.0);
        let moved = dirty.with_start_sec(12.5);
        assert_eq!((moved.width, moved.height), (1, MAX_DIMENSION));
        assert_eq!(moved.fps, DEFAULT_FPS);
        assert_eq!(moved.start_sec, 12.5);
        assert_eq!(moved.source, PathBuf::from("a.mp4"));
        assert_eq!(dirty.width, 0);
        assert_eq!(dirty.height, 999_999);
        assert!(dirty.fps.is_nan());
        assert_eq!(dirty.start_sec, -3.0);
    }

    #[test]
    fn loop_mode_defaults_to_off_and_sanitized_preserves_it() {
        assert_eq!(PumpLoopMode::default(), PumpLoopMode::Off);
        assert_eq!(config("a.mp4", 2, 2, 25.0, 0.0).loop_mode, PumpLoopMode::Off);
        let mut repeat = config("a.mp4", 2, 2, 25.0, 0.0);
        repeat.loop_mode = PumpLoopMode::Repeat;
        assert_eq!(repeat.sanitized().loop_mode, PumpLoopMode::Repeat);
        assert_eq!(repeat.loop_mode, PumpLoopMode::Repeat, "original unchanged");
    }

    #[test]
    fn needs_restart_on_eof_table() {
        // Only Repeat + dead restarts; alive ("no frame yet") never does,
        // and Off never does even at EOF.
        assert!(!needs_restart_on_eof(PumpLoopMode::Off, true));
        assert!(!needs_restart_on_eof(PumpLoopMode::Off, false));
        assert!(!needs_restart_on_eof(PumpLoopMode::Repeat, true));
        assert!(needs_restart_on_eof(PumpLoopMode::Repeat, false));
    }

    // --- playback-rate ladder stepping -------------------------------------
    // (No ladder constant is defined in playback.rs: these steppers take
    // the caller's ladder, and the reuse test passes transport's
    // constants through.)

    #[test]
    fn next_playback_rate_table_on_between_and_past_the_ends() {
        let ladder = [0.5, 1.0, 1.5, 2.0, 4.0];
        let cases: [(f64, f64); 11] = [
            (0.25, 0.5),  // below the first rung -> first rung
            (0.0, 0.5),   // below the first rung -> first rung
            (-2.0, 0.5),  // well below -> first rung
            (0.5, 1.0),   // exactly on a rung -> one rung up
            (0.75, 1.0),  // between rungs -> snaps up
            (1.0, 1.5),   // exactly on a rung
            (1.25, 1.5),  // between rungs -> snaps up
            (1.5, 2.0),   // exactly on a rung
            (3.0, 4.0),   // between rungs -> snaps up to the top
            (4.0, 4.0),   // on the top rung -> clamps at the last rung
            (100.0, 4.0), // past the top -> clamps at the last rung
        ];
        for (current, expected) in cases {
            assert_eq!(
                next_playback_rate(current, &ladder),
                expected,
                "next from {current}"
            );
        }
        // Single-rung ladder: every current resolves to that rung.
        assert_eq!(next_playback_rate(1.0, &[2.0]), 2.0);
        assert_eq!(next_playback_rate(2.0, &[2.0]), 2.0);
        assert_eq!(next_playback_rate(99.0, &[2.0]), 2.0);
    }

    #[test]
    fn prev_playback_rate_table_on_between_and_past_the_ends() {
        let ladder = [0.5, 1.0, 1.5, 2.0, 4.0];
        let cases: [(f64, f64); 11] = [
            (100.0, 4.0), // past the top -> last rung
            (4.0, 2.0),   // exactly on the top rung -> one rung down
            (3.0, 2.0),   // between rungs -> snaps down
            (2.0, 1.5),   // exactly on a rung
            (1.5, 1.0),   // exactly on a rung
            (1.25, 1.0),  // between rungs -> snaps down
            (1.0, 0.5),   // exactly on a rung
            (0.75, 0.5),  // between rungs -> snaps down
            (0.5, 0.5),   // on the bottom rung -> clamps at the first rung
            (0.25, 0.5),  // below the first rung -> clamps at the first rung
            (-2.0, 0.5),  // well below -> clamps at the first rung
        ];
        for (current, expected) in cases {
            assert_eq!(
                prev_playback_rate(current, &ladder),
                expected,
                "prev from {current}"
            );
        }
        // Single-rung ladder: every current resolves to that rung.
        assert_eq!(prev_playback_rate(99.0, &[2.0]), 2.0);
        assert_eq!(prev_playback_rate(2.0, &[2.0]), 2.0);
        assert_eq!(prev_playback_rate(1.0, &[2.0]), 2.0);
    }

    #[test]
    fn playback_rate_ladder_is_sanitized_before_stepping() {
        // Unsorted, duplicated and dirty input sanitises to
        // [0.5, 1.0, 2.0, 4.0]: entries <= 0.0 and non-finite entries
        // are dropped, the rest sorted and deduplicated.
        let dirty = [4.0, 1.0, 2.0, 1.0, 0.0, -3.0, f64::NAN, f64::INFINITY, 2.0, 0.5];
        assert_eq!(next_playback_rate(0.5, &dirty), 1.0);
        assert_eq!(next_playback_rate(1.0, &dirty), 2.0);
        assert_eq!(next_playback_rate(2.0, &dirty), 4.0);
        assert_eq!(next_playback_rate(4.0, &dirty), 4.0);
        assert_eq!(prev_playback_rate(4.0, &dirty), 2.0);
        assert_eq!(prev_playback_rate(2.0, &dirty), 1.0);
        assert_eq!(prev_playback_rate(1.0, &dirty), 0.5);
        assert_eq!(prev_playback_rate(0.5, &dirty), 0.5);
        // Identical to stepping on the clean ladder directly.
        let clean = [0.5, 1.0, 2.0, 4.0];
        for current in [0.5, 0.75, 1.0, 1.5, 2.0, 3.0, 4.0] {
            assert_eq!(
                next_playback_rate(current, &dirty),
                next_playback_rate(current, &clean),
                "next from {current}"
            );
            assert_eq!(
                prev_playback_rate(current, &dirty),
                prev_playback_rate(current, &clean),
                "prev from {current}"
            );
        }
    }

    #[test]
    fn playback_rate_empty_or_all_invalid_ladder_falls_back_to_current() {
        // Documented fallback: finite current unchanged, non-finite
        // current becomes 1.0.
        let all_invalid = [0.0, -1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY];
        let empty: &[f64] = &[];
        for ladder in [empty, &all_invalid[..]] {
            assert_eq!(next_playback_rate(2.5, ladder), 2.5);
            assert_eq!(prev_playback_rate(2.5, ladder), 2.5);
            assert_eq!(next_playback_rate(0.0, ladder), 0.0);
            assert_eq!(next_playback_rate(-2.0, ladder), -2.0);
            assert_eq!(next_playback_rate(f64::NAN, ladder), 1.0);
            assert_eq!(prev_playback_rate(f64::NAN, ladder), 1.0);
            assert_eq!(next_playback_rate(f64::INFINITY, ladder), 1.0);
            assert_eq!(prev_playback_rate(f64::NEG_INFINITY, ladder), 1.0);
        }
    }

    #[test]
    fn playback_rate_rung_within_epsilon_reads_as_on_the_rung() {
        let ladder = [1.0, 2.0, 4.0];
        // Within 1e-9 of rung 2.0 (either side): next still steps up
        // past it and prev still steps down below it, exactly as from
        // 2.0 itself.
        for current in [2.0 - 5e-10, 2.0, 2.0 + 5e-10] {
            assert_eq!(next_playback_rate(current, &ladder), 4.0, "next from {current}");
            assert_eq!(prev_playback_rate(current, &ladder), 1.0, "prev from {current}");
        }
        // Outside the epsilon: ordinary between-rungs snapping.
        assert_eq!(next_playback_rate(1.5, &ladder), 2.0);
        assert_eq!(prev_playback_rate(2.5, &ladder), 2.0);
    }

    #[test]
    fn playback_rate_non_finite_current_on_non_empty_ladder_clamps_by_formula() {
        // `current` is used as given against current ± 1e-9: NaN
        // matches no rung (next -> last, prev -> first), +inf clamps
        // to the last rung both ways, -inf to the first both ways.
        let ladder = [0.5, 1.0, 2.0, 4.0];
        assert_eq!(next_playback_rate(f64::NAN, &ladder), 4.0);
        assert_eq!(prev_playback_rate(f64::NAN, &ladder), 0.5);
        assert_eq!(next_playback_rate(f64::INFINITY, &ladder), 4.0);
        assert_eq!(prev_playback_rate(f64::INFINITY, &ladder), 4.0);
        assert_eq!(next_playback_rate(f64::NEG_INFINITY, &ladder), 0.5);
        assert_eq!(prev_playback_rate(f64::NEG_INFINITY, &ladder), 0.5);
    }

    #[test]
    fn playback_rate_steppers_reuse_transport_ladder_constants() {
        // No ladder is copied into playback.rs: transport's pub
        // constants pass straight through as the `ladder` argument.
        // SHUTTLE_RATE_TIERS = [1.0, 2.0, 4.0].
        assert_eq!(
            next_playback_rate(1.0, &crate::transport::SHUTTLE_RATE_TIERS),
            2.0
        );
        assert_eq!(
            next_playback_rate(4.0, &crate::transport::SHUTTLE_RATE_TIERS),
            4.0
        );
        assert_eq!(
            prev_playback_rate(4.0, &crate::transport::SHUTTLE_RATE_TIERS),
            2.0
        );
        assert_eq!(
            prev_playback_rate(1.0, &crate::transport::SHUTTLE_RATE_TIERS),
            1.0
        );
        // SHUTTLE_LADDER = [-8, -4, -2, -1, 0, 1, 2, 4, 8]: the
        // sanitiser keeps only its positive rungs [1, 2, 4, 8].
        assert_eq!(next_playback_rate(4.0, &crate::transport::SHUTTLE_LADDER), 8.0);
        assert_eq!(next_playback_rate(8.0, &crate::transport::SHUTTLE_LADDER), 8.0);
        assert_eq!(prev_playback_rate(8.0, &crate::transport::SHUTTLE_LADDER), 4.0);
        assert_eq!(prev_playback_rate(1.0, &crate::transport::SHUTTLE_LADDER), 1.0);
        assert_eq!(prev_playback_rate(0.0, &crate::transport::SHUTTLE_LADDER), 1.0);
    }

    // --- playback duration labels -------------------------------------------

    #[test]
    fn playback_duration_label_zero_frames_is_zero_timecode() {
        assert_eq!(playback_duration_label(0, 30.0), "00:00.0");
        assert_eq!(playback_duration_label(0, 25.0), "00:00.0");
    }

    #[test]
    fn playback_duration_label_frames_at_30fps_match_format_timecode() {
        // 30 fps * 65.5 s = 1965 frames exactly.
        assert_eq!(playback_duration_label(1965, 30.0), "01:05.5");
        assert_eq!(
            playback_duration_label(1965, 30.0),
            crate::preview::format_timecode(65.5)
        );
        // A different valid rate is honoured: 1500 frames at 25 fps = 60 s.
        assert_eq!(playback_duration_label(1500, 25.0), "01:00.0");
    }

    #[test]
    fn playback_duration_label_bad_fps_falls_back_to_30() {
        // Non-finite / <= 0 fps falls back to 30 fps, so the same
        // 1965 frames still label as 65.5 s.
        for fps in [0.0, -30.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(
                playback_duration_label(1965, fps),
                "01:05.5",
                "duration fps {fps}"
            );
            assert_eq!(
                playback_time_remaining_label(0, 1965, fps),
                "-01:05.5",
                "remaining fps {fps}"
            );
        }
    }

    #[test]
    fn playback_time_remaining_label_prefixes_and_clamps_at_zero() {
        assert_eq!(playback_time_remaining_label(0, 1965, 30.0), "-01:05.5");
        // 30 frames remaining at 30 fps = 1 s.
        assert_eq!(playback_time_remaining_label(1935, 1965, 30.0), "-00:01.0");
        // At the end, and past it (saturating_sub), remaining clamps
        // to zero instead of underflowing.
        assert_eq!(playback_time_remaining_label(1965, 1965, 30.0), "-00:00.0");
        assert_eq!(playback_time_remaining_label(2000, 1965, 30.0), "-00:00.0");
        assert_eq!(
            playback_time_remaining_label(u64::MAX, 1965, 30.0),
            "-00:00.0"
        );
    }

    #[test]
    fn config_for_source_builds_sanitized_off_config() {
        let cfg = config_for_source("dir/clip.mp4", 640, 360, 25.0, 2.5);
        assert_eq!(cfg.source, PathBuf::from("dir/clip.mp4"));
        assert_eq!((cfg.width, cfg.height, cfg.fps, cfg.start_sec), (640, 360, 25.0, 2.5));
        assert_eq!(cfg.loop_mode, PumpLoopMode::Off);
        // Associated form agrees, field for field.
        assert_eq!(
            FramePumpConfig::config_for_source("dir/clip.mp4", 640, 360, 25.0, 2.5),
            cfg
        );

        // Any AsRef<Path> works; every field is sanitised.
        let path = Path::new("dir/other.mp4");
        let dirty = config_for_source(path, 0, 99_999, f64::NAN, -3.0);
        assert_eq!(dirty.source, PathBuf::from("dir/other.mp4"));
        assert_eq!(
            (dirty.width, dirty.height, dirty.fps, dirty.start_sec),
            (1, MAX_DIMENSION, DEFAULT_FPS, 0.0)
        );
        assert_eq!(dirty.loop_mode, PumpLoopMode::Off);

        let owned = config_for_source(PathBuf::from("a/b.mp4"), 2, 3, 30.0, 0.0);
        assert_eq!(owned.source, PathBuf::from("a/b.mp4"));
        assert_eq!((owned.width, owned.height), (2, 3));

        // Source is preserved verbatim (empty stays empty; FramePump::start
        // is the layer that rejects it).
        assert!(config_for_source("", 2, 2, 25.0, 0.0).source.as_os_str().is_empty());
    }

    #[test]
    fn config_for_source_looping_builds_sanitized_repeat_config() {
        let cfg = config_for_source_looping("dir/clip.mp4", 1920, 1080, 30.0, 1.25);
        assert_eq!(cfg.source, PathBuf::from("dir/clip.mp4"));
        assert_eq!(
            (cfg.width, cfg.height, cfg.fps, cfg.start_sec),
            (1920, 1080, 30.0, 1.25)
        );
        assert_eq!(cfg.loop_mode, PumpLoopMode::Repeat);
        assert_eq!(
            FramePumpConfig::config_for_source_looping("dir/clip.mp4", 1920, 1080, 30.0, 1.25),
            cfg
        );

        // Same sanitising as the non-looping builder.
        let dirty = config_for_source_looping("x.mp4", u32::MAX, 0, f64::INFINITY, f64::NAN);
        assert_eq!(dirty.source, PathBuf::from("x.mp4"));
        assert_eq!(
            (dirty.width, dirty.height, dirty.fps, dirty.start_sec),
            (MAX_DIMENSION, 1, DEFAULT_FPS, 0.0)
        );
        assert_eq!(dirty.loop_mode, PumpLoopMode::Repeat);
    }

    #[test]
    fn suggested_dimensions_identity_when_fits_and_never_upscales() {
        assert_eq!(suggested_dimensions(640, 360, 1920), (640, 360));
        assert_eq!(suggested_dimensions(1920, 1080, 1920), (1920, 1080), "exactly at cap");
        assert_eq!(suggested_dimensions(640, 360, 8192), (640, 360), "larger cap: no upscale");
        assert_eq!(suggested_dimensions(1, 1, 1), (1, 1));
        assert_eq!(
            FramePumpConfig::suggested_dimensions(640, 360, 1920),
            (640, 360)
        );
    }

    #[test]
    fn suggested_dimensions_downscales_landscape_and_portrait() {
        // Landscape: exact quarter scale to the 1920 cap.
        assert_eq!(suggested_dimensions(7680, 4320, 1920), (1920, 1080));
        assert_eq!(suggested_dimensions(7680, 4320, 3840), (3840, 2160));
        // Portrait: the height is the limiting axis, aspect preserved.
        assert_eq!(suggested_dimensions(1080, 1920, 720), (405, 720));
        assert_eq!(suggested_dimensions(4320, 7680, 1920), (1080, 1920));
        // Square stays square.
        assert_eq!(suggested_dimensions(3000, 3000, 1000), (1000, 1000));
    }

    #[test]
    fn suggested_dimensions_zero_source_and_zero_max() {
        // Zero in either source dimension -> (0, 0) sentinel, whatever the cap.
        assert_eq!(suggested_dimensions(0, 1080, 1920), (0, 0));
        assert_eq!(suggested_dimensions(1920, 0, 1920), (0, 0));
        assert_eq!(suggested_dimensions(0, 0, 1920), (0, 0));
        assert_eq!(suggested_dimensions(0, 0, 0), (0, 0));
        // max_dimension == 0 -> no per-call cap, only MAX_DIMENSION:
        // fitting sources are returned unchanged...
        assert_eq!(suggested_dimensions(1920, 1080, 0), (1920, 1080));
        assert_eq!(suggested_dimensions(640, 360, 0), (640, 360));
        // ...and oversized sources are aspect-scaled down to fit 8192.
        assert_eq!(suggested_dimensions(9000, 4500, 0), (8192, 4096));
    }

    #[test]
    fn suggested_dimensions_global_cap_and_rounding() {
        // A per-call cap above MAX_DIMENSION is limited to MAX_DIMENSION.
        assert_eq!(suggested_dimensions(16384, 8192, 16384), (8192, 4096));
        assert_eq!(suggested_dimensions(9000, 4500, 16_384), (8192, 4096));
        // ...but a source that fits MAX_DIMENSION is still identity.
        assert_eq!(suggested_dimensions(7680, 4320, 16_384), (7680, 4320));
        // Rounding to nearest: 333 * 0.5 = 166.5 rounds to 167.
        assert_eq!(suggested_dimensions(1000, 333, 500), (500, 167));
        // Minimum 1: the 1px axis would round to 0 at this scale.
        assert_eq!(suggested_dimensions(10_000, 1, 10), (10, 1));
        assert_eq!(suggested_dimensions(1, 10_000, 10), (1, 10));
    }

    // --- decode args --------------------------------------------------------

    #[test]
    fn build_decode_args_shape_and_seek_before_input() {
        let args = args_strings(&config("clip.mp4", 640, 360, 25.0, 2.5));
        assert_eq!(
            args,
            vec![
                "-hide_banner", "-loglevel", "error", "-nostdin", "-protocol_whitelist",
                "file,pipe", "-ss", "2.500000", "-i", "clip.mp4", "-map", "0:v:0", "-an", "-sn",
                "-dn", "-vf", "scale=640:360", "-f",
                "rawvideo", "-pix_fmt", "rgba", "-",
            ]
            .iter()
            .map(|s| s.to_string())
            .collect::<Vec<_>>()
        );
        // Input seeking: `-ss` (with its value) precedes `-i`.
        let ss = args.iter().position(|a| a == "-ss").expect("-ss present");
        let i = args.iter().position(|a| a == "-i").expect("-i present");
        assert!(ss < i, "-ss at {ss} must precede -i at {i}");
        // Protocol whitelist (with its value) precedes `-i`.
        let whitelist = args
            .iter()
            .position(|a| a == "-protocol_whitelist")
            .expect("-protocol_whitelist present");
        assert_eq!(args[whitelist + 1], "file,pipe");
        assert!(
            whitelist < i,
            "-protocol_whitelist at {whitelist} must precede -i at {i}"
        );
        // Streaming pump: no one-frame limit like the preview grab.
        assert!(!args.iter().any(|a| a == "-frames:v"), "no frame limit: {args:?}");
        assert_eq!(args.last().map(String::as_str), Some("-"));
    }

    #[test]
    fn build_decode_args_uses_sanitised_values() {
        let args = args_strings(&config("clip.mp4", 0, 99_999, f64::NAN, -3.0));
        let whitelist = args
            .iter()
            .position(|a| a == "-protocol_whitelist")
            .expect("-protocol_whitelist present");
        assert_eq!(args[whitelist + 1], "file,pipe");
        let i = args.iter().position(|a| a == "-i").expect("-i present");
        assert!(
            whitelist < i,
            "-protocol_whitelist at {whitelist} must precede -i at {i}"
        );
        assert!(args.iter().any(|a| a == "scale=1:8192"), "{args:?}");
        let ss = args.iter().position(|a| a == "-ss").expect("-ss present");
        assert_eq!(args[ss + 1], "0.000000");
    }

    // --- vf_chain -----------------------------------------------------------

    #[test]
    fn build_decode_args_with_vf_chain_appends_after_scale_exact_argv() {
        let chained = config("clip.mp4", 640, 360, 25.0, 2.5)
            .with_vf_chain("eq=brightness=0.25:contrast=1.2,gblur=sigma=4");
        assert_eq!(
            chained.vf_chain.as_deref(),
            Some("eq=brightness=0.25:contrast=1.2,gblur=sigma=4")
        );
        let args = args_strings(&chained);
        // Exact golden: identical to the baseline
        // `build_decode_args_shape_and_seek_before_input` argv except
        // the single `-vf` element gains `,<chain>` after `scale=...`.
        assert_eq!(
            args,
            vec![
                "-hide_banner", "-loglevel", "error", "-nostdin", "-protocol_whitelist",
                "file,pipe", "-ss", "2.500000", "-i", "clip.mp4", "-map", "0:v:0", "-an", "-sn",
                "-dn", "-vf", "scale=640:360,eq=brightness=0.25:contrast=1.2,gblur=sigma=4", "-f",
                "rawvideo", "-pix_fmt", "rgba", "-",
            ]
            .iter()
            .map(|s| s.to_string())
            .collect::<Vec<_>>()
        );
        assert_eq!(args.iter().filter(|a| *a == "-vf").count(), 1, "{args:?}");

        // A raw (unsanitised) field is sanitised on the way into argv:
        // surrounding whitespace and a trailing newline are dropped.
        let mut raw = config("clip.mp4", 640, 360, 25.0, 2.5);
        raw.vf_chain = Some("  eq=brightness=0.25\n".to_string());
        let raw_args = args_strings(&raw);
        let vf = raw_args.iter().position(|a| a == "-vf").expect("-vf present");
        assert_eq!(raw_args[vf + 1], "scale=640:360,eq=brightness=0.25");
    }

    #[test]
    fn vf_chain_blank_sanitizes_to_none_and_matches_baseline_argv() {
        // Baseline golden is pinned by
        // `build_decode_args_shape_and_seek_before_input` (the `config`
        // helper above now carries `vf_chain: None`); blank chains must
        // reproduce it byte-for-byte via both entry points.
        let baseline = args_strings(&config("clip.mp4", 640, 360, 25.0, 2.5));
        for blank in ["", "   ", "\n\r", " \t\n "] {
            let chained = config("clip.mp4", 640, 360, 25.0, 2.5).with_vf_chain(blank);
            assert_eq!(chained.vf_chain, None, "chain {blank:?}");
            assert_eq!(args_strings(&chained), baseline, "chain {blank:?}");

            let mut raw = config("clip.mp4", 640, 360, 25.0, 2.5);
            raw.vf_chain = Some(blank.to_string());
            assert_eq!(raw.sanitized().vf_chain, None, "raw chain {blank:?}");
            assert_eq!(args_strings(&raw), baseline, "raw chain {blank:?}");
        }
    }

    #[test]
    fn with_vf_chain_sanitizes_and_preserves_other_fields() {
        let mut base = config("dir/a.mp4", 0, 999_999, f64::NAN, -3.0);
        base.loop_mode = PumpLoopMode::Repeat;
        let chained = base.with_vf_chain("  eq=brightness=0.25\r\n,gblur=sigma=2\n");
        // '\r'/'\n' stripped, surrounding whitespace trimmed.
        assert_eq!(chained.vf_chain.as_deref(), Some("eq=brightness=0.25,gblur=sigma=2"));
        // Every other field comes from the sanitised copy.
        assert_eq!(chained.source, PathBuf::from("dir/a.mp4"));
        assert_eq!(
            (chained.width, chained.height, chained.fps, chained.start_sec),
            (1, MAX_DIMENSION, DEFAULT_FPS, 0.0)
        );
        assert_eq!(chained.loop_mode, PumpLoopMode::Repeat);

        // `sanitized()` likewise preserves the sanitised chain without
        // mutating the raw original.
        let mut raw = config("a.mp4", 2, 2, 25.0, 0.0);
        raw.vf_chain = Some("  eq=brightness=0.25\n".to_string());
        assert_eq!(raw.sanitized().vf_chain.as_deref(), Some("eq=brightness=0.25"));
        assert_eq!(raw.vf_chain.as_deref(), Some("  eq=brightness=0.25\n"));
        assert_eq!(config("a.mp4", 2, 2, 25.0, 0.0).sanitized().vf_chain, None);

        // T1066 round-trip: `with_start_sec` preserves the chain and
        // `with_vf_chain` (accepting an owned `String` too) preserves
        // a previously-set start.
        let started = chained.with_start_sec(12.5);
        assert_eq!(started.start_sec, 12.5);
        assert_eq!(started.vf_chain.as_deref(), Some("eq=brightness=0.25,gblur=sigma=2"));
        let rechained = started.with_vf_chain("gblur=sigma=4".to_string());
        assert_eq!(rechained.start_sec, 12.5);
        assert_eq!(rechained.vf_chain.as_deref(), Some("gblur=sigma=4"));
        assert_eq!(rechained.loop_mode, PumpLoopMode::Repeat);
    }

    #[test]
    fn vf_chain_fingerprint_none_blank_stability_and_change() {
        assert_eq!(config("a.mp4", 2, 2, 25.0, 0.0).vf_chain_fingerprint(), 0);
        let mut blank = config("a.mp4", 2, 2, 25.0, 0.0);
        blank.vf_chain = Some("  \n".to_string());
        assert_eq!(blank.vf_chain_fingerprint(), 0, "blank sanitises to None");

        let chained = config("a.mp4", 2, 2, 25.0, 0.0).with_vf_chain("eq=brightness=0.25");
        // Pinned FNV-1a-64 of "eq=brightness=0.25" (offset basis
        // 14695981039346656037, prime 1099511628211).
        assert_eq!(chained.vf_chain_fingerprint(), 3_115_031_188_360_197_947);
        assert_eq!(
            chained.vf_chain_fingerprint(),
            chained.vf_chain_fingerprint(),
            "stable across calls"
        );
        // Sanitised-equivalent forms (raw field or builder) agree.
        let equivalent = config("a.mp4", 2, 2, 25.0, 0.0).with_vf_chain(" eq=brightness=0.25\r\n");
        assert_eq!(chained.vf_chain_fingerprint(), equivalent.vf_chain_fingerprint());
        let mut raw = config("a.mp4", 2, 2, 25.0, 0.0);
        raw.vf_chain = Some("eq=brightness=0.25".to_string());
        assert_eq!(chained.vf_chain_fingerprint(), raw.vf_chain_fingerprint());

        let different = config("a.mp4", 2, 2, 25.0, 0.0).with_vf_chain("eq=brightness=0.5");
        assert_ne!(chained.vf_chain_fingerprint(), different.vf_chain_fingerprint());
        assert_ne!(chained.vf_chain_fingerprint(), 0);
    }

    // --- frame_bytes --------------------------------------------------------

    #[test]
    fn frame_bytes_exact_sizes() {
        assert_eq!(frame_bytes(1, 1), Some(4));
        assert_eq!(frame_bytes(2, 2), Some(16));
        assert_eq!(frame_bytes(1920, 1080), Some(1920 * 1080 * 4));
        // Exactly at the 512 MiB cap is allowed.
        assert_eq!(frame_bytes(16384, 8192), Some(MAX_FRAME_BYTES));
    }

    #[test]
    fn frame_bytes_rejects_zero_overflow_and_over_cap() {
        assert_eq!(frame_bytes(0, 5), None);
        assert_eq!(frame_bytes(5, 0), None);
        assert_eq!(frame_bytes(0, 0), None);
        // Over the 512 MiB cap.
        assert_eq!(frame_bytes(16384, 16384), None);
        assert_eq!(frame_bytes(8192, 16385), None);
        // Checked-multiplication overflow.
        assert_eq!(frame_bytes(u32::MAX, u32::MAX), None);
        assert_eq!(frame_bytes(u32::MAX, 1 << 20), None);
    }

    // --- reader loop --------------------------------------------------------

    #[test]
    fn reader_emits_frames_with_index_and_pts() {
        let data: Vec<u8> = [10u8, 20, 30].iter().flat_map(|b| [*b; 4]).collect();
        let (tx, rx) = sync_channel(16);
        let cancel = AtomicBool::new(false);
        let counters = PumpCounters::new();
        pump_reader(Cursor::new(data), 4, 25.0, 0.0, tx, &cancel, &counters);

        let frames = collect_frames(&rx);
        assert_eq!(frames.len(), 3);
        // Counters: one per successful send, with their bytes; no drops.
        let stats = counters.snapshot(1_000);
        assert_eq!(stats.frames_emitted, frames.len() as u64);
        assert_eq!(stats.bytes_emitted, 12);
        assert_eq!(stats.frames_dropped_stale, 0);
        assert_eq!(stats.started_at_unix_ms, 1_000);
        for (n, expected_byte) in [10u8, 20, 30].iter().enumerate() {
            let frame = &frames[n];
            assert_eq!(frame.index, n as u64);
            assert!(
                (frame.pts_sec - n as f64 / 25.0).abs() < 1e-12,
                "frame {n} pts {}",
                frame.pts_sec
            );
            assert_eq!(frame.rgba, vec![*expected_byte; 4]);
        }
    }

    #[test]
    fn reader_drops_partial_trailing_frame_at_eof() {
        let mut data = vec![7u8; 8]; // two full 4-byte frames
        data.extend_from_slice(&[9, 9]); // partial third frame
        let (tx, rx) = sync_channel(16);
        let cancel = AtomicBool::new(false);
        let counters = PumpCounters::new();
        pump_reader(Cursor::new(data), 4, 25.0, 0.0, tx, &cancel, &counters);

        let frames = collect_frames(&rx);
        assert_eq!(frames.len(), 2);
        // The partial trailing frame is neither emitted nor "dropped".
        assert_eq!(counters.frames_emitted.load(Ordering::Relaxed), 2);
        assert_eq!(counters.bytes_emitted.load(Ordering::Relaxed), 8);
        assert_eq!(counters.frames_dropped_stale.load(Ordering::Relaxed), 0);
        assert_eq!(frames[1].index, 1);
    }

    #[test]
    fn reader_with_pre_set_cancel_emits_nothing() {
        let (tx, rx) = sync_channel(16);
        let cancel = AtomicBool::new(true);
        let counters = PumpCounters::new();
        pump_reader(Cursor::new(vec![1u8; 40]), 4, 25.0, 0.0, tx, &cancel, &counters);
        assert!(collect_frames(&rx).is_empty());
        assert_eq!(counters.snapshot(0).frames_emitted, 0);
        assert_eq!(counters.snapshot(0).frames_dropped_stale, 0);
    }

    #[test]
    fn reader_cancel_mid_stream_stops_promptly() {
        // 10k synthetic frames: without cancellation the reader would
        // run for a while; with the bounded channel it also blocks on
        // send until we drain, so both stop paths are exercised.
        let data = vec![3u8; 4 * 10_000];
        let (tx, rx) = sync_channel(4);
        let cancel = Arc::new(AtomicBool::new(false));
        let reader_cancel = Arc::clone(&cancel);
        let counters = PumpCounters::new();
        let reader_counters = counters.clone();
        let handle = std::thread::spawn(move || {
            pump_reader(Cursor::new(data), 4, 25.0, 0.0, tx, &reader_cancel, &reader_counters)
        });

        for _ in 0..3 {
            rx.recv_timeout(Duration::from_secs(5))
                .expect("frame before cancel");
        }
        cancel.store(true, Ordering::SeqCst);

        // Drain until the channel disconnects; the reader must notice
        // the flag (between frames) and exit promptly, not stream all
        // 10k frames.
        let mut drained = 0usize;
        loop {
            match rx.recv_timeout(Duration::from_secs(2)) {
                Ok(_) => drained += 1,
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    panic!("reader did not stop promptly after cancel")
                }
            }
        }
        handle.join().expect("reader thread finishes");
        assert!(drained < 10_000, "cancel should cut the stream short");
        // Every frame actually received was counted as emitted; a
        // cancel-abandoned frame is not a receiver-hangup drop.
        let stats = counters.snapshot(0);
        assert_eq!(stats.frames_emitted, (3 + drained) as u64);
        assert_eq!(stats.bytes_emitted, stats.frames_emitted * 4);
        assert_eq!(stats.frames_dropped_stale, 0);
    }

    #[test]
    fn reader_sanitises_invalid_fps_for_pts() {
        let (tx, rx) = sync_channel(16);
        let cancel = AtomicBool::new(false);
        let counters = PumpCounters::new();
        pump_reader(Cursor::new(vec![1u8; 8]), 4, f64::NAN, 0.0, tx, &cancel, &counters);
        let frames = collect_frames(&rx);
        assert_eq!(frames.len(), 2);
        assert!((frames[1].pts_sec - 1.0 / DEFAULT_FPS).abs() < 1e-12);
    }

    #[test]
    fn absolute_pts_sec_is_start_plus_pts() {
        let frame = PumpedFrame {
            index: 25,
            pts_sec: 1.0,
            rgba: vec![0u8; 4],
            start_sec: 12.5,
        };
        assert_eq!(frame.absolute_pts_sec(), 12.5 + 1.0);
        // First pumped frame: pts 0, so absolute time is the start itself.
        let first = PumpedFrame { pts_sec: 0.0, index: 0, ..frame.clone() };
        assert_eq!(first.absolute_pts_sec(), 12.5);
    }

    #[test]
    fn reader_stamps_sanitized_start_sec_on_every_frame() {
        let (tx, rx) = sync_channel(16);
        let cancel = AtomicBool::new(false);
        let counters = PumpCounters::new();
        pump_reader(Cursor::new(vec![1u8; 12]), 4, 25.0, 12.5, tx, &cancel, &counters);
        let frames = collect_frames(&rx);
        assert_eq!(frames.len(), 3);
        for (n, frame) in frames.iter().enumerate() {
            assert_eq!(frame.start_sec, 12.5, "frame {n} stamped start");
            assert!(
                (frame.absolute_pts_sec() - (12.5 + n as f64 / 25.0)).abs() < 1e-12,
                "frame {n} absolute {}",
                frame.absolute_pts_sec()
            );
        }

        // Invalid starts are sanitised to 0.0 at emission, like fps.
        for bad in [-3.0, f64::NAN, f64::INFINITY] {
            let (tx, rx) = sync_channel(16);
            let cancel = AtomicBool::new(false);
            let counters = PumpCounters::new();
            pump_reader(Cursor::new(vec![1u8; 4]), 4, 25.0, bad, tx, &cancel, &counters);
            let frames = collect_frames(&rx);
            assert_eq!(frames[0].start_sec, 0.0, "start {bad}");
            assert_eq!(frames[0].absolute_pts_sec(), frames[0].pts_sec);
        }
    }

    // --- observability ---------------------------------------------------------

    #[test]
    fn reader_counts_dropped_when_receiver_hangs_up_mid_stream() {
        // Bounded channel (4) against a 10k-frame Cursor: the reader
        // blocks on send when full, so after we take one frame and
        // drop the receiver, its next send must fail and be counted.
        let data = vec![5u8; 4 * 10_000];
        let (tx, rx) = sync_channel(4);
        let cancel = Arc::new(AtomicBool::new(false));
        let reader_cancel = Arc::clone(&cancel);
        let counters = PumpCounters::new();
        let reader_counters = counters.clone();
        let handle = std::thread::spawn(move || {
            pump_reader(Cursor::new(data), 4, 25.0, 0.0, tx, &reader_cancel, &reader_counters)
        });

        rx.recv_timeout(Duration::from_secs(5))
            .expect("first frame before hangup");
        drop(rx);

        // Bounded wait: the dropped count must reach >= 1 promptly.
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while counters.frames_dropped_stale.load(Ordering::Relaxed) == 0 {
            assert!(
                std::time::Instant::now() < deadline,
                "reader did not count a dropped frame after receiver hangup"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        handle.join().expect("reader thread finishes");

        let stats = counters.snapshot(0);
        assert!(stats.frames_dropped_stale >= 1, "dropped {:?}", stats);
        // Only the few frames that fit the bounded channel (plus the
        // one received above) can have been emitted before hangup.
        assert!(
            stats.frames_emitted >= 1 && stats.frames_emitted < 10_000,
            "emitted {}",
            stats.frames_emitted
        );
        assert_eq!(stats.bytes_emitted, stats.frames_emitted * 4);
    }

    #[test]
    fn stats_snapshot_uptime_and_fps() {
        let (tx, rx) = channel();
        let mut pump = test_pump(rx);
        // A fresh hand-fed pump starts at zero with epoch start time.
        assert_eq!(pump.stats(), PumpStats::default());

        pump.started_at_unix_ms = 1_000;
        pump.frames_emitted.store(120, Ordering::Relaxed);
        pump.frames_dropped_stale.store(3, Ordering::Relaxed);
        pump.bytes_emitted.store(480, Ordering::Relaxed);

        let stats = pump.stats();
        assert_eq!(
            stats,
            PumpStats {
                frames_emitted: 120,
                frames_dropped_stale: 3,
                bytes_emitted: 480,
                started_at_unix_ms: 1_000,
            }
        );

        // Uptime saturates at 0 for "now" at/before the start, and the
        // fps is guarded to 0 there rather than dividing by zero.
        for now in [0, 999, 1_000] {
            assert_eq!(pump.uptime_sec(now), 0.0, "now {now}");
            assert_eq!(pump.frames_per_second(now), 0.0, "now {now}");
            assert_eq!(stats.uptime_sec(now), 0.0, "now {now}");
            assert_eq!(stats.frames_per_second(now), 0.0, "now {now}");
        }
        assert!((pump.uptime_sec(2_500) - 1.5).abs() < 1e-12);
        assert!((pump.uptime_sec(61_500) - 60.5).abs() < 1e-12);
        // 120 frames over 1.5 s = 80 fps.
        assert!((pump.frames_per_second(2_500) - 80.0).abs() < 1e-9);
        assert!((stats.frames_per_second(2_500) - 80.0).abs() < 1e-9);
        drop(tx);
    }

    // --- poll_latest ----------------------------------------------------------

    #[test]
    fn poll_latest_keeps_only_newest_frame() {
        let (tx, rx) = channel();
        tx.send(frame(0, 10)).expect("send 0");
        tx.send(frame(1, 20)).expect("send 1");
        tx.send(frame(2, 30)).expect("send 2");
        drop(tx);

        let mut pump = test_pump(rx);
        let latest = pump.poll_latest().expect("newest frame");
        assert_eq!(latest.index, 2);
        assert_eq!(latest.rgba, vec![30u8; 4]);
        // Stale frames were dropped and the channel is exhausted.
        assert!(pump.poll_latest().is_none());
    }

    #[test]
    fn poll_latest_empty_channel_is_none_and_stop_is_idempotent() {
        let (tx, rx) = channel();
        let mut pump = test_pump(rx);
        assert!(pump.poll_latest().is_none());
        assert!(!pump.is_alive());
        pump.stop();
        pump.stop();
        assert!(pump.poll_latest().is_none());
        drop(tx);
    }

    // --- stderr helpers -----------------------------------------------------

    #[test]
    fn stderr_tail_collapses_whitespace() {
        assert_eq!(stderr_tail(b"  line one\n\tline   two  "), "line one line two");
        assert_eq!(stderr_tail(b""), "");
        assert_eq!(stderr_tail(b" \n\t "), "");
    }

    #[test]
    fn drain_stderr_tail_keeps_only_recent_bytes() {
        let data: Vec<u8> = (0..100_000u32).map(|i| (i % 251) as u8).collect();
        let drained = drain_stderr_tail(Cursor::new(data.clone()));
        assert_eq!(drained.len(), STDERR_KEEP_BYTES);
        assert_eq!(drained.as_slice(), &data[data.len() - STDERR_KEEP_BYTES..]);
    }

    // --- start validation (no real ffmpeg spawned) --------------------------

    #[test]
    fn start_rejects_empty_source_and_program() {
        let empty_source = config("", 64, 64, 30.0, 0.0);
        match FramePump::start(empty_source, OsStr::new("ffmpeg")) {
            Err(PlaybackError::InvalidConfig(msg)) => {
                assert!(msg.contains("source"), "{msg}")
            }
            Err(other) => panic!("expected InvalidConfig, got {other}"),
            Ok(_) => panic!("expected InvalidConfig, got a running pump"),
        }

        match FramePump::start(config("a.mp4", 64, 64, 30.0, 0.0), OsStr::new("")) {
            Err(PlaybackError::InvalidConfig(msg)) => {
                assert!(msg.contains("ffmpeg"), "{msg}")
            }
            Err(other) => panic!("expected InvalidConfig, got {other}"),
            Ok(_) => panic!("expected InvalidConfig, got a running pump"),
        }
    }

    #[test]
    fn start_with_missing_ffmpeg_is_spawn_error() {
        // The binary does not exist, so no real ffmpeg runs: this only
        // exercises the supervisor's spawn-failure handshake.
        match FramePump::start(
            config("a.mp4", 64, 64, 30.0, 0.0),
            OsStr::new("openreel-definitely-missing-ffmpeg-t686"),
        ) {
            Err(PlaybackError::Spawn(msg)) => {
                assert!(msg.contains("could not run ffmpeg"), "{msg}")
            }
            Err(other) => panic!("expected Spawn, got {other}"),
            Ok(_) => panic!("expected Spawn, got a running pump"),
        }
    }

    #[test]
    fn restart_with_bogus_program_preserves_old_pump() {
        // `test_pump` retains a missing ffmpeg program, so the restart's
        // replacement start must fail with Spawn *before* the old pump
        // is touched: config, receiver (queued frame still pollable),
        // cancel flag and stderr slot all survive — the documented
        // success-only swap.
        let (tx, rx) = channel();
        tx.send(frame(7, 42)).expect("send queued frame");
        let mut pump = test_pump(rx);
        let config_before = pump.config().clone();

        match pump.restart_with_same_config() {
            Err(PlaybackError::Spawn(msg)) => {
                assert!(msg.contains("could not run ffmpeg"), "{msg}")
            }
            Err(other) => panic!("expected Spawn, got {other}"),
            Ok(()) => panic!("expected Spawn, got a restarted pump"),
        }

        assert_eq!(pump.config(), &config_before);
        assert!(!pump.cancel.load(Ordering::SeqCst), "cancel not set on failure");
        assert!(!pump.is_alive());
        let latest = pump.poll_latest().expect("queued frame survives failed restart");
        assert_eq!(latest.index, 7);
        assert_eq!(latest.rgba, vec![42u8; 4]);
    }

    #[test]
    fn restart_at_with_bogus_program_preserves_old_pump() {
        // Mirror of `restart_with_bogus_program_preserves_old_pump`:
        // `test_pump` retains a missing ffmpeg program, so the
        // replacement start attempted by `restart_at(12.5)` must fail
        // with Spawn *before* the old pump is touched — config
        // (including the old `start_sec`, not the attempted 12.5),
        // receiver (queued frame still pollable), cancel flag and
        // stderr slot all survive the success-only swap.
        let (tx, rx) = channel();
        tx.send(frame(7, 42)).expect("send queued frame");
        let mut pump = test_pump(rx);
        *pump.stderr_text.lock().expect("stderr slot") = "old tail".to_string();
        let config_before = pump.config().clone();

        match pump.restart_at(12.5) {
            Err(PlaybackError::Spawn(msg)) => {
                assert!(msg.contains("could not run ffmpeg"), "{msg}")
            }
            Err(other) => panic!("expected Spawn, got {other}"),
            Ok(()) => panic!("expected Spawn, got a restarted pump"),
        }

        assert_eq!(pump.config(), &config_before);
        assert_eq!(pump.config().start_sec, 0.0, "attempted 12.5 not adopted");
        assert!(!pump.cancel.load(Ordering::SeqCst), "cancel not set on failure");
        assert!(!pump.is_alive());
        assert_eq!(pump.stderr_tail(), "old tail");
        let latest = pump.poll_latest().expect("queued frame survives failed restart_at");
        assert_eq!(latest.index, 7);
        assert_eq!(latest.rgba, vec![42u8; 4]);
        drop(tx);
    }

    #[test]
    fn restart_at_bad_starts_sanitize_to_zero_and_preserve_pump_on_failure() {
        // `restart_at` of a negative/NaN (etc.) start must hand
        // `FramePump::start` `start_sec == 0.0`, i.e. start from the
        // beginning on success. With the bogus program the start
        // fails before any pump/config exists, so the successful
        // `config().start_sec == 0.0` of a replacement pump cannot be
        // observed here (no real ffmpeg in tests). What is pinned:
        // (1) the pure half — `with_start_sec`, the exact config
        // `restart_at` builds, sanitises these inputs to 0.0 (also
        // reflected in the `-ss` decode arg); and (2) the error path
        // for these inputs preserves the old pump/config untouched.
        for input in [-1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let attempted = config("a.mp4", 2, 2, 25.0, 5.0).with_start_sec(input);
            assert_eq!(attempted.start_sec, 0.0, "start {input}");
            let args = args_strings(&attempted);
            let ss = args.iter().position(|a| a == "-ss").expect("-ss present");
            assert_eq!(args[ss + 1], "0.000000", "start {input}");

            let (tx, rx) = channel();
            tx.send(frame(3, 9)).expect("send queued frame");
            let mut pump = test_pump(rx);
            let config_before = pump.config().clone();
            match pump.restart_at(input) {
                Err(PlaybackError::Spawn(msg)) => {
                    assert!(msg.contains("could not run ffmpeg"), "{msg}")
                }
                Err(other) => panic!("expected Spawn for {input}, got {other}"),
                Ok(()) => panic!("expected Spawn for {input}, got a restarted pump"),
            }
            assert_eq!(pump.config(), &config_before, "start {input}");
            assert!(
                !pump.cancel.load(Ordering::SeqCst),
                "cancel not set on failure for {input}"
            );
            let latest = pump
                .poll_latest()
                .expect("queued frame survives failed restart_at");
            assert_eq!(latest.index, 3, "start {input}");
            assert_eq!(latest.rgba, vec![9u8; 4], "start {input}");
            drop(tx);
        }
    }

    // --- stall surfacing ----------------------------------------------------

    #[test]
    fn stall_expired_boundary_table() {
        let base = Instant::now();
        let threshold = Duration::from_secs(5);
        // No frame yet (never started / never emitted): never
        // expired, whatever `now` or threshold.
        assert!(!stall_expired(None, base, threshold));
        assert!(!stall_expired(None, base + Duration::from_secs(3600), Duration::ZERO));
        assert_eq!(stall_elapsed(None, base), None);
        // Future `last` (clock skew): never expired, no elapsed.
        let future = base + Duration::from_secs(10);
        assert!(!stall_expired(Some(future), base, threshold));
        assert!(!stall_expired(Some(future), base, Duration::ZERO));
        assert_eq!(stall_elapsed(Some(future), base), None);
        // Inside / exactly at / past the threshold: strictly
        // greater, so exactly-at is not expired.
        assert!(!stall_expired(Some(base), base, threshold));
        assert!(!stall_expired(
            Some(base),
            base + Duration::from_millis(4_999),
            threshold
        ));
        assert!(
            !stall_expired(Some(base), base + threshold, threshold),
            "exact threshold is not stalled"
        );
        assert!(stall_expired(
            Some(base),
            base + threshold + Duration::from_nanos(1),
            threshold
        ));
        assert!(stall_expired(
            Some(base),
            base + Duration::from_secs(60),
            threshold
        ));
        assert_eq!(stall_elapsed(Some(base), base + threshold), Some(threshold));
        assert_eq!(stall_elapsed(Some(base), base), Some(Duration::ZERO));
        // Zero threshold: only a strictly positive silence expires.
        assert!(!stall_expired(Some(base), base, Duration::ZERO));
        assert!(stall_expired(
            Some(base),
            base + Duration::from_nanos(1),
            Duration::ZERO
        ));
        // The documented default budget is the 5 s const, with the
        // same exact-threshold boundary.
        assert_eq!(PUMP_STALL_THRESHOLD, Duration::from_secs(5));
        assert!(!stall_expired(
            Some(base),
            base + PUMP_STALL_THRESHOLD,
            PUMP_STALL_THRESHOLD
        ));
        assert!(stall_expired(
            Some(base),
            base + PUMP_STALL_THRESHOLD + Duration::from_secs(1),
            PUMP_STALL_THRESHOLD
        ));
    }

    #[test]
    fn reader_stamps_last_frame_at_on_successful_emit_only() {
        let counters = PumpCounters::new();
        assert_eq!(counters.last_frame_at(), None);
        let before = Instant::now();
        let (tx, rx) = sync_channel(16);
        let cancel = AtomicBool::new(false);
        pump_reader(Cursor::new(vec![1u8; 8]), 4, 25.0, 0.0, tx, &cancel, &counters);
        let after = Instant::now();
        assert_eq!(collect_frames(&rx).len(), 2);
        let last = counters.last_frame_at().expect("successful emits stamp last_frame_at");
        assert!(
            last >= before && last <= after,
            "stamp {last:?} within [{before:?}, {after:?}]"
        );

        // A pre-cancelled reader emits nothing and stamps nothing.
        let cancelled = PumpCounters::new();
        let (tx, rx) = sync_channel(16);
        let cancel = AtomicBool::new(true);
        pump_reader(Cursor::new(vec![1u8; 8]), 4, 25.0, 0.0, tx, &cancel, &cancelled);
        assert!(collect_frames(&rx).is_empty());
        assert_eq!(cancelled.last_frame_at(), None);
        assert_eq!(cancelled.snapshot(0).frames_emitted, 0);
    }

    #[test]
    fn pump_is_stalled_requires_alive_supervisor_and_expired_silence() {
        let (tx, rx) = channel();
        let mut pump = test_pump(rx);
        // Fake a live supervisor (the `is_alive` proxy for "child
        // not exited"): a thread parked on recv, released by
        // dropping `done_tx` before `stop()` joins it below.
        let (done_tx, done_rx) = channel::<()>();
        pump.handle = Some(std::thread::spawn(move || {
            let _ = done_rx.recv();
        }));
        assert!(pump.is_alive());

        let base = Instant::now();
        // No frame emitted yet: never stalled, however old `now` is.
        assert_eq!(pump.last_frame_at(), None);
        assert_eq!(pump.stall_duration(base + Duration::from_secs(3600)), None);
        assert!(!pump.is_stalled_with(Duration::ZERO, base + Duration::from_secs(3600)));

        // Inject the last-emit stamp directly (a real pump's
        // reader sets it on every successful send; `test_pump`
        // has no reader thread).
        *pump.last_frame_stamp.lock().expect("last_frame_at slot") = Some(base);
        assert_eq!(pump.last_frame_at(), Some(base));
        assert_eq!(pump.stall_duration(base), Some(Duration::ZERO));
        assert_eq!(
            pump.stall_duration(base + Duration::from_secs(7)),
            Some(Duration::from_secs(7))
        );
        // Boundary through the pump: exact threshold not stalled,
        // 1 ns past it is.
        assert!(!pump.is_stalled_with(PUMP_STALL_THRESHOLD, base + PUMP_STALL_THRESHOLD));
        assert!(pump.is_stalled_with(
            PUMP_STALL_THRESHOLD,
            base + PUMP_STALL_THRESHOLD + Duration::from_nanos(1)
        ));
        // Clock skew: a `now` before the last emit is never stalled.
        *pump.last_frame_stamp.lock().expect("last_frame_at slot") =
            Some(base + Duration::from_secs(10));
        assert_eq!(pump.stall_duration(base), None);
        assert!(!pump.is_stalled_with(Duration::ZERO, base));

        // Wall-clock form (`is_stalled`): any strictly positive
        // silence trips a zero threshold; a generous one does not.
        *pump.last_frame_stamp.lock().expect("last_frame_at slot") = Some(base);
        std::thread::sleep(Duration::from_millis(2));
        assert!(pump.is_stalled(Duration::ZERO));
        assert!(!pump.is_stalled(Duration::from_secs(3600)));

        // Release the fake supervisor, then stop: a stopped pump
        // is not alive, hence never stalled.
        drop(done_tx);
        pump.stop();
        assert!(!pump.is_alive());
        assert!(!pump.is_stalled_with(
            PUMP_STALL_THRESHOLD,
            Instant::now() + Duration::from_secs(3600)
        ));
        drop(tx);
    }

    #[test]
    fn pump_is_stalled_dead_pump_is_false_despite_long_silence() {
        // `test_pump` has no supervisor handle, so it is never
        // alive: a long silence is EOF/error territory, not a
        // stall — even though `stall_duration` still reports it.
        let (tx, rx) = channel();
        let pump = test_pump(rx);
        let base = Instant::now();
        *pump.last_frame_stamp.lock().expect("last_frame_at slot") = Some(base);
        assert!(!pump.is_alive());
        assert!(!pump.is_stalled_with(
            PUMP_STALL_THRESHOLD,
            base + Duration::from_secs(3600)
        ));
        assert!(!pump.is_stalled(PUMP_STALL_THRESHOLD));
        assert_eq!(
            pump.stall_duration(base + Duration::from_secs(9)),
            Some(Duration::from_secs(9))
        );
        drop(tx);
    }

    #[test]
    fn pump_is_running_mirrors_is_alive_with_fake_supervisor() {
        let (tx, rx) = channel();
        let mut pump = test_pump(rx);
        // Fake a live supervisor (the `is_alive` proxy for "child
        // not exited"), exactly as in
        // `pump_is_stalled_requires_alive_supervisor_and_expired_silence`:
        // a thread parked on recv, released by dropping `done_tx`
        // before `stop()` joins it below.
        let (done_tx, done_rx) = channel::<()>();
        pump.handle = Some(std::thread::spawn(move || {
            let _ = done_rx.recv();
        }));
        assert!(pump.is_alive());
        assert!(pump.is_running());
        assert_eq!(pump.is_running(), pump.is_alive());
        assert!(pump_is_running(&pump));
        assert_eq!(pump_is_running(&pump), pump.is_alive());

        // Release the fake supervisor, then stop: a stopped pump is
        // not running (and not alive), via the method and the
        // free-function form alike.
        drop(done_tx);
        pump.stop();
        assert!(!pump.is_alive());
        assert!(!pump.is_running());
        assert_eq!(pump.is_running(), pump.is_alive());
        assert!(!pump_is_running(&pump));
        assert_eq!(pump_is_running(&pump), pump.is_alive());
        drop(tx);
    }

    #[test]
    fn pump_is_running_dead_pump_is_false() {
        // `test_pump` has no supervisor handle, so it is never
        // alive/running.
        let (tx, rx) = channel();
        let pump = test_pump(rx);
        assert!(!pump.is_alive());
        assert!(!pump.is_running());
        assert_eq!(pump.is_running(), pump.is_alive());
        assert!(!pump_is_running(&pump));
        assert_eq!(pump_is_running(&pump), pump.is_alive());
        drop(tx);
    }

    // --- pump stats / health labels (T1772) ---------------------------------

    #[test]
    fn sanitize_label_fps_maps_nan_and_infinities_to_zero() {
        // `PumpStats`' integer counters/uptime cannot actually yield a
        // non-finite rate today, so this guard is defensive — but it
        // is pinned directly: NaN (and ±inf) become 0, finite rates
        // pass through unchanged, and this is *not* the config
        // sanitiser (which would fall back to DEFAULT_FPS).
        assert_eq!(sanitize_label_fps(f64::NAN), 0.0);
        assert_eq!(sanitize_label_fps(f64::INFINITY), 0.0);
        assert_eq!(sanitize_label_fps(f64::NEG_INFINITY), 0.0);
        assert_eq!(sanitize_label_fps(0.0), 0.0);
        assert_eq!(sanitize_label_fps(29.75), 29.75);
        assert_eq!(sanitize_fps(f64::NAN), DEFAULT_FPS);
    }

    #[test]
    fn pump_stats_label_exact_table_at_fixed_now() {
        // Exact strings at a fixed `now`: fps is
        // `frames_emitted / uptime_sec(now)` (started_at_unix_ms up to
        // now), `{fps:.0}`-rounded; counts are
        // frames_emitted/frames_dropped_stale verbatim.
        let cases: [(PumpStats, u64, &str); 7] = [
            // 120 frames / 1.5 s = 80 fps.
            (
                PumpStats {
                    frames_emitted: 120,
                    frames_dropped_stale: 3,
                    bytes_emitted: 480,
                    started_at_unix_ms: 1_000,
                },
                2_500,
                "80 fps · 120 frames · 3 dropped",
            ),
            // Zero uptime (now == start): fps guarded to 0.
            (
                PumpStats {
                    frames_emitted: 45,
                    frames_dropped_stale: 0,
                    bytes_emitted: 0,
                    started_at_unix_ms: 1_000,
                },
                1_000,
                "0 fps · 45 frames · 0 dropped",
            ),
            // Clock skew (now before start): uptime saturates to 0.
            (
                PumpStats {
                    frames_emitted: 45,
                    frames_dropped_stale: 2,
                    bytes_emitted: 0,
                    started_at_unix_ms: 2_000,
                },
                1_000,
                "0 fps · 45 frames · 2 dropped",
            ),
            // Default/never-emitted stats.
            (PumpStats::default(), 5_000, "0 fps · 0 frames · 0 dropped"),
            // Rounding up: 119 / 4 s = 29.75 -> "30".
            (
                PumpStats {
                    frames_emitted: 119,
                    frames_dropped_stale: 1,
                    bytes_emitted: 0,
                    started_at_unix_ms: 0,
                },
                4_000,
                "30 fps · 119 frames · 1 dropped",
            ),
            // Rounding down: 254 / 10 s = 25.4 -> "25".
            (
                PumpStats {
                    frames_emitted: 254,
                    frames_dropped_stale: 7,
                    bytes_emitted: 0,
                    started_at_unix_ms: 0,
                },
                10_000,
                "25 fps · 254 frames · 7 dropped",
            ),
            // Large counts verbatim (no grouping separators).
            (
                PumpStats {
                    frames_emitted: 1_234_567,
                    frames_dropped_stale: 890,
                    bytes_emitted: 0,
                    started_at_unix_ms: 0,
                },
                1_000,
                "1234567 fps · 1234567 frames · 890 dropped",
            ),
        ];
        for (stats, now_ms, expected) in cases {
            assert_eq!(
                pump_stats_label_at(&stats, now_ms),
                expected,
                "stats {stats:?} now {now_ms}"
            );
        }
    }

    #[test]
    fn pump_health_label_stalled_suffix_table_at_fixed_now() {
        // Exact composition: unstalled == the stats label; stalled ==
        // stats label + " · Stalled" suffix.
        let stats = PumpStats {
            frames_emitted: 120,
            frames_dropped_stale: 3,
            bytes_emitted: 480,
            started_at_unix_ms: 1_000,
        };
        assert_eq!(
            pump_health_label_at(&stats, false, 2_500),
            "80 fps · 120 frames · 3 dropped"
        );
        assert_eq!(
            pump_health_label_at(&stats, false, 2_500),
            pump_stats_label_at(&stats, 2_500)
        );
        assert_eq!(
            pump_health_label_at(&stats, true, 2_500),
            "80 fps · 120 frames · 3 dropped · Stalled"
        );

        let zero = PumpStats::default();
        assert_eq!(
            pump_health_label_at(&zero, false, 5_000),
            "0 fps · 0 frames · 0 dropped"
        );
        assert_eq!(
            pump_health_label_at(&zero, true, 5_000),
            "0 fps · 0 frames · 0 dropped · Stalled"
        );
    }

    #[test]
    fn pump_stats_and_health_labels_public_wrappers() {
        // Zero emitted: the fps segment is 0 at any `now`, so the
        // wall-clock wrappers are exact without a timing race.
        let zero = PumpStats {
            frames_emitted: 0,
            frames_dropped_stale: 5,
            bytes_emitted: 0,
            started_at_unix_ms: 0,
        };
        assert_eq!(pump_stats_label(&zero), "0 fps · 0 frames · 5 dropped");
        assert_eq!(pump_health_label(&zero, false), "0 fps · 0 frames · 5 dropped");
        assert_eq!(
            pump_health_label(&zero, true),
            "0 fps · 0 frames · 5 dropped · Stalled"
        );

        // Non-zero wrapper: 4 frames over ~2 s = ~2 fps. The `{:.0}`
        // rounding band [1.5, 2.5) tolerates ~0.6 s of elapsed time
        // after the `now` capture, so this stays exact.
        let recent = PumpStats {
            frames_emitted: 4,
            frames_dropped_stale: 1,
            bytes_emitted: 64,
            started_at_unix_ms: now_unix_ms().saturating_sub(2_000),
        };
        assert_eq!(pump_stats_label(&recent), "2 fps · 4 frames · 1 dropped");
        assert_eq!(
            pump_health_label(&recent, true),
            "2 fps · 4 frames · 1 dropped · Stalled"
        );
    }

    // --- error type ---------------------------------------------------------

    #[test]
    fn playback_error_display_and_error_trait() {
        assert!(PlaybackError::Spawn("boom".to_string())
            .to_string()
            .contains("boom"));
        assert!(PlaybackError::InvalidConfig("bad".to_string())
            .to_string()
            .contains("bad"));
        assert!(PlaybackError::FrameTooLarge
            .to_string()
            .contains(&MAX_FRAME_BYTES.to_string()));
        let _: &dyn Error = &PlaybackError::FrameTooLarge;
    }
}
